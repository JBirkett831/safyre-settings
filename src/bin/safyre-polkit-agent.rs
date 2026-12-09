//! `safyre-polkit-agent`: Safyre's polkit authentication agent. Asks for
//! your password in a round drop when something needs an administrator.
//!
//! `SAFYRE_POLKIT_DEMO=1` skips D-Bus and shows a demo prompt at once
//! (Enter: "Try again", Esc: quit). Handy for screenshots.

use std::sync::mpsc;
use std::time::Instant;

use safyre_settings::{
    polkit::{
        self, Action, Key, Outcome, Prompt, Queue, Request, UiEvent,
        helper::{Canceller, HelperSession, converse},
        prompt::wipe,
    },
    render::{Renderer, gpu::Gpu},
};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::{ElementState, KeyEvent, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    keyboard::{self, ModifiersState, NamedKey},
    platform::wayland::WindowAttributesExtWayland,
    window::{Window, WindowId},
};

const USAGE: &str = "usage: safyre-polkit-agent

Safyre's polkit authentication agent: asks for your password when an
app needs an administrator. Started by the session; takes no options.
SAFYRE_POLKIT_DEMO=1 shows a demo prompt without talking to polkit.";
const APP_ID: &str = "safyre-polkit-agent";
const DEMO_COOKIE: &str = "demo";

#[derive(Debug)]
enum Ev {
    Ui(UiEvent),
    /// Something PAM said while checking.
    Note {
        cookie: String,
        text: String,
    },
    /// Checking finished: right (true), wrong (false), or it could not be done.
    Checked {
        cookie: String,
        result: Result<bool, String>,
    },
}

/// The prompt on screen, its window, and the check running for it.
struct Shown {
    cookie: String,
    user: String,
    prompt: Prompt,
    check: Option<Canceller>,
    renderer: Renderer,
    gpu: Gpu,
}

impl Drop for Shown {
    /// However the prompt goes away, a check still running is stopped, so
    /// the password copy in it doesn't wait on PAM.
    fn drop(&mut self) {
        if let Some(c) = self.check.take() {
            c.cancel();
        }
    }
}

struct App {
    demo: bool,
    queue: Queue,
    shown: Option<Shown>,
    proxy: EventLoopProxy<Ev>,
    mods: ModifiersState,
    animating: bool,
}

fn main() {
    if let Some(a) = std::env::args().nth(1) {
        if a == "-h" || a == "--help" {
            println!("{USAGE}");
            return;
        }
        eprintln!("safyre-polkit-agent: unknown option {a}\n{USAGE}");
        std::process::exit(2);
    }
    let demo = std::env::var("SAFYRE_POLKIT_DEMO").is_ok_and(|v| v == "1");
    if let Err(e) = run(demo) {
        eprintln!("safyre-polkit-agent: {e:#}");
        std::process::exit(1);
    }
}

fn run(demo: bool) -> anyhow::Result<()> {
    let el = EventLoop::<Ev>::with_user_event().build()?;
    let proxy = el.create_proxy();
    // Kept open for as long as we run: dropping it unregisters us.
    let _conn = if demo {
        None
    } else {
        let (tx, rx) = mpsc::channel();
        let conn = match polkit::register(tx) {
            Ok(c) => c,
            Err(e) if format!("{e:#}").contains("already") => {
                println!("safyre-polkit-agent: another agent already answers for this session");
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let bridge = proxy.clone();
        std::thread::spawn(move || {
            while let Ok(ev) = rx.recv() {
                if bridge.send_event(Ev::Ui(ev)).is_err() {
                    break;
                }
            }
        });
        Some(conn)
    };
    let mut app = App {
        demo,
        queue: Queue::default(),
        shown: None,
        proxy,
        mods: ModifiersState::empty(),
        animating: false,
    };
    el.run_app(&mut app)?;
    Ok(())
}

impl App {
    fn open(&mut self, el: &ActiveEventLoop, req: Request) {
        let attrs = Window::default_attributes()
            .with_title("Password needed")
            .with_name(APP_ID, APP_ID)
            .with_inner_size(LogicalSize::new(360.0, 360.0));
        let made = Gpu::create(el, attrs).and_then(|(gpu, gl)| Ok((gpu, Renderer::new(gl)?)));
        match made {
            Ok((gpu, renderer)) => {
                gpu.window.request_redraw();
                self.shown = Some(Shown {
                    prompt: Prompt::new(&req.message, &req.user),
                    cookie: req.cookie,
                    user: req.user,
                    check: None,
                    renderer,
                    gpu,
                });
            }
            Err(e) => {
                eprintln!("safyre-polkit-agent: no window: {e:#}");
                if self.demo {
                    el.exit();
                } else {
                    // Don't leave polkit waiting on a prompt nobody sees.
                    polkit::reply(&req.cookie, Outcome::Cancelled);
                    self.next(el);
                }
            }
        }
    }

    /// Close the shown prompt and show the next waiting one.
    fn next(&mut self, el: &ActiveEventLoop) {
        self.shown = None;
        self.animating = false;
        if self.demo {
            el.exit();
        } else if let Some(req) = self.queue.finish() {
            self.open(el, req);
        }
    }

    fn cancel(&mut self, el: &ActiveEventLoop) {
        if let Some(s) = &self.shown
            && !self.demo
        {
            polkit::reply(&s.cookie, Outcome::Cancelled);
        }
        self.next(el);
    }

    fn key(&mut self, event: &KeyEvent, el: &ActiveEventLoop) {
        let Some(s) = &mut self.shown else { return };
        // While checking, the prompt takes only Escape (cancel).
        let keys: Vec<Key> = match &event.logical_key {
            keyboard::Key::Named(NamedKey::Enter) => vec![Key::Enter],
            keyboard::Key::Named(NamedKey::Escape) => vec![Key::Escape],
            keyboard::Key::Named(NamedKey::Backspace) => vec![Key::Backspace],
            _ if self.mods.control_key() || self.mods.alt_key() || self.mods.super_key() => {
                vec![]
            }
            _ => event
                .text
                .as_deref()
                .unwrap_or("")
                .chars()
                .filter(|c| !c.is_control())
                .map(Key::Char)
                .collect(),
        };
        for k in keys {
            match s.prompt.key(k) {
                Action::None => {}
                Action::Cancel => return self.cancel(el),
                Action::Submit(mut password) if self.demo => {
                    wipe(&mut password);
                    s.prompt.wrong(Instant::now());
                }
                Action::Submit(password) => {
                    let canceller = Canceller::default();
                    s.check = Some(canceller.clone());
                    let (user, cookie) = (s.user.clone(), s.cookie.clone());
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || check(&user, &cookie, password, &canceller, &proxy));
                }
            }
        }
        s.gpu.window.request_redraw();
    }

    fn draw(&mut self) {
        let Some(s) = &mut self.shown else { return };
        let scale = s.gpu.window.scale_factor() as f32;
        let size = s.gpu.window.inner_size();
        let (w, h) = (size.width as f32 / scale, size.height as f32 / scale);
        s.renderer.set_scale(scale);
        let scene = s.prompt.scene(w, h, Instant::now());
        self.animating = scene.animating;
        s.renderer
            .draw(&scene, w, h, (size.width, size.height), 1.0);
        s.gpu.present();
    }
}

/// Run one helper conversation with `password`, then wipe it.
/// `canceller` ends it early (the person pressed Escape or the prompt closed).
fn check(
    user: &str,
    cookie: &str,
    mut password: String,
    canceller: &Canceller,
    proxy: &EventLoopProxy<Ev>,
) {
    let talk = || -> std::io::Result<bool> {
        let mut session = HelperSession::start(user, cookie)?;
        canceller.watch(&session)?;
        converse(&mut session, &password, |text| {
            let _ = proxy.send_event(Ev::Note {
                cookie: cookie.to_string(),
                text,
            });
        })
    };
    let result = talk().map_err(|e| format!("Could not check the password: {e}"));
    wipe(&mut password);
    let _ = proxy.send_event(Ev::Checked {
        cookie: cookie.to_string(),
        result,
    });
}

impl ApplicationHandler<Ev> for App {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.demo && self.shown.is_none() {
            let user = std::env::var("USER").unwrap_or_else(|_| "you".into());
            self.open(
                el,
                Request {
                    cookie: DEMO_COOKIE.into(),
                    message: "Demo: install something".into(),
                    user,
                },
            );
        }
    }

    fn user_event(&mut self, el: &ActiveEventLoop, ev: Ev) {
        match ev {
            Ev::Ui(UiEvent::Show(req)) => {
                if self.queue.push(req.clone()) {
                    self.open(el, req);
                }
            }
            Ev::Ui(UiEvent::Close { cookie }) => {
                // polkit cancelled it and already has its answer: no reply.
                if self.queue.cancel(&cookie) == polkit::CancelEffect::CloseShown {
                    self.next(el);
                }
            }
            Ev::Note { cookie, text } => {
                if let Some(s) = self.shown.as_mut().filter(|s| s.cookie == cookie) {
                    s.prompt.note(&text);
                    s.gpu.window.request_redraw();
                }
            }
            Ev::Checked { cookie, result } => {
                let Some(s) = self.shown.as_mut().filter(|s| s.cookie == cookie) else {
                    return;
                };
                s.check = None;
                match result {
                    Ok(true) => {
                        polkit::reply(&cookie, Outcome::Done);
                        self.next(el);
                    }
                    Ok(false) => {
                        s.prompt.wrong(Instant::now());
                        s.gpu.window.request_redraw();
                    }
                    Err(text) => {
                        s.prompt.wrong(Instant::now());
                        s.prompt.note(&text);
                        s.gpu.window.request_redraw();
                    }
                }
            }
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if self.shown.as_ref().is_none_or(|s| s.gpu.window.id() != id) {
            return;
        }
        match event {
            WindowEvent::CloseRequested => self.cancel(el),
            WindowEvent::Resized(size) => {
                if let Some(s) = &self.shown {
                    s.gpu.resize(size.width, size.height);
                    s.gpu.window.request_redraw();
                }
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Some(s) = &self.shown {
                    s.gpu.window.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            WindowEvent::ModifiersChanged(m) => self.mods = m.state(),
            WindowEvent::KeyboardInput { event, .. } if event.state == ElementState::Pressed => {
                self.key(&event, el);
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        match &self.shown {
            Some(s) if self.animating => {
                s.gpu.window.request_redraw();
                el.set_control_flow(ControlFlow::Poll);
            }
            _ => el.set_control_flow(ControlFlow::Wait),
        }
    }
}
