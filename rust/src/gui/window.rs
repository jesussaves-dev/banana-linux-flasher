//! Runs the user interface in one window that is drawn by the CPU.

use std::num::NonZeroU32;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{Context, ViewportBuilder, ViewportCommand, ViewportEvent, ViewportId, ViewportInfo};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, OwnedDisplayHandle};
use winit::window::{Window, WindowId};

use super::raster::{Canvas, Renderer};
use crate::{Error, Result};

/// Limits animations, which ask for the next frame immediately.
const FRAME: Duration = Duration::from_millis(12);

/// egui asked for a new frame at this time.
struct Repaint(Instant);

pub trait App {
    /// Draws one frame; `ui` covers the whole window.
    fn frame(&mut self, ui: &mut egui::Ui);
}

struct Screen {
    window: Arc<Window>,
    input: egui_winit::State,
    surface: softbuffer::Surface<OwnedDisplayHandle, Arc<Window>>,
    info: ViewportInfo,
    renderer: Renderer,
    shown: bool,
}

struct Runner<A> {
    ctx: Context,
    viewport: ViewportBuilder,
    app: A,
    screen: Option<Screen>,
    /// When to draw next, if at all.
    due: Option<Instant>,
    drawn: Instant,
    result: Result<()>,
}

/// Shows `app` until its window is closed.
pub fn run<A: App>(viewport: ViewportBuilder, create: impl FnOnce(&Context) -> A) -> Result<()> {
    let failed = |err| Error::msg(format!("the window system is not available: {err}"));
    let event_loop = EventLoop::<Repaint>::with_user_event().build().map_err(failed)?;
    let ctx = Context::default();
    let proxy = Mutex::new(event_loop.create_proxy());
    ctx.set_request_repaint_callback(move |info| {
        // egui uses the longest delay for "never".
        if let Some(at) = Instant::now().checked_add(info.delay)
            && let Ok(proxy) = proxy.lock()
        {
            // Fails only when the event loop has ended.
            let _ = proxy.send_event(Repaint(at));
        }
    });
    let app = create(&ctx);
    let mut runner = Runner {
        ctx,
        viewport,
        app,
        screen: None,
        due: None,
        drawn: Instant::now(),
        result: Ok(()),
    };
    event_loop.run_app(&mut runner).map_err(failed)?;
    runner.result
}

impl Screen {
    fn open(events: &ActiveEventLoop, ctx: &Context, viewport: &ViewportBuilder) -> Result<Self> {
        let failed = |err: &dyn std::fmt::Display| Error::msg(err.to_string());
        // Hidden until it has content.
        let viewport = viewport.clone().with_visible(false);
        let window =
            Arc::new(egui_winit::create_window(ctx, events, &viewport).map_err(|e| failed(&e))?);
        #[cfg(windows)]
        {
            use winit::platform::windows::{IconExtWindows, WindowExtWindows};
            // The icon in the executable has a version for each size.
            window.set_taskbar_icon(winit::window::Icon::from_resource(1, None).ok());
        }
        let display =
            softbuffer::Context::new(events.owned_display_handle()).map_err(|e| failed(&e))?;
        let surface = softbuffer::Surface::new(&display, window.clone()).map_err(|e| failed(&e))?;
        let input = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, ctx, &window, true);
        Ok(Self { window, input, surface, info, renderer: Renderer::default(), shown: false })
    }

    /// Runs the user interface and shows it. Returns whether to go on.
    fn draw(&mut self, ctx: &Context, app: &mut impl App) -> Result<bool> {
        egui_winit::update_viewport_info(&mut self.info, ctx, &self.window, false);
        let mut input = self.input.take_egui_input(&self.window);
        input.viewports = std::iter::once((ViewportId::ROOT, self.info.clone())).collect();
        let mut close = self.info.close_requested();
        self.info.events.clear();

        let mut output = ctx.run_ui(input, |ui| app.frame(ui));
        self.input.handle_platform_output(&self.window, output.platform_output);
        for viewport in output.viewport_output.into_values() {
            for command in &viewport.commands {
                match command {
                    ViewportCommand::CancelClose => close = false,
                    ViewportCommand::Close => close = true,
                    _ => {}
                }
            }
            let (info, window) = (&mut self.info, &self.window);
            egui_winit::process_viewport_commands(
                ctx,
                info,
                viewport.commands,
                window,
                &mut Vec::new(),
            );
        }

        self.renderer.update(&mut output.textures_delta);
        let shown = if close {
            Ok(())
        } else {
            let primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
            self.present(output.pixels_per_point, &primitives)
        };
        self.renderer.free(&mut output.textures_delta);
        match shown {
            Ok(()) => {}
            // A window that worked before may be gone or changing its size. The
            // next frame tries again; a running flash must not end because of it.
            Err(_) if self.shown => {}
            Err(err) => return Err(Error::msg(format!("the window cannot be drawn: {err}"))),
        }
        if !self.shown && !close {
            self.shown = true;
            self.window.set_visible(true);
        }
        Ok(!close)
    }

    fn present(
        &mut self,
        scale: f32,
        primitives: &[egui::ClippedPrimitive],
    ) -> Result<(), softbuffer::SoftBufferError> {
        let size = self.window.inner_size();
        // A minimized window on Windows has no size.
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            return Ok(());
        };
        self.surface.resize(width, height)?;
        let mut pixels = self.surface.buffer_mut()?;
        pixels.fill(0);
        let (width, height) = (size.width as usize, size.height as usize);
        let mut canvas = Canvas { pixels: &mut pixels, width, height };
        self.renderer.paint(&mut canvas, scale, primitives);
        pixels.present()
    }
}

impl<A: App> Runner<A> {
    fn schedule(&mut self, at: Instant) {
        self.due = Some(self.due.map_or(at, |due| due.min(at)));
    }

    fn draw(&mut self, events: &ActiveEventLoop) {
        let Some(screen) = &mut self.screen else { return };
        self.due = None;
        self.drawn = Instant::now();
        match screen.draw(&self.ctx, &mut self.app) {
            Ok(true) => {}
            Ok(false) => events.exit(),
            Err(err) => {
                self.result = Err(err);
                events.exit();
            }
        }
    }
}

impl<A: App> ApplicationHandler<Repaint> for Runner<A> {
    fn new_events(&mut self, _: &ActiveEventLoop, _: StartCause) {}

    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.screen.is_some() {
            return;
        }
        match Screen::open(events, &self.ctx, &self.viewport) {
            Ok(screen) => {
                self.screen = Some(screen);
                self.draw(events);
            }
            Err(err) => {
                self.result = Err(err);
                events.exit();
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, Repaint(at): Repaint) {
        // While a window is moved or its menu is open, Windows runs a loop of
        // its own that never reaches `about_to_wait` but does redraw.
        if let Some(screen) = &self.screen
            && self.due.is_some_and(|due| due.max(self.drawn + FRAME) + FRAME < Instant::now())
        {
            screen.window.request_redraw();
        }
        self.schedule(at);
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(screen) = &mut self.screen else { return };
        let response = screen.input.on_window_event(&screen.window, &event);
        match event {
            WindowEvent::RedrawRequested => self.draw(events),
            WindowEvent::CloseRequested => {
                screen.info.events.push(ViewportEvent::Close);
                self.schedule(Instant::now());
            }
            _ if response.repaint => self.schedule(Instant::now()),
            _ => {}
        }
    }

    /// Frames are drawn here and not in `RedrawRequested`, which systems hold
    /// back for hidden windows. Those still have to notice a finished job.
    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let next = |due: Instant, drawn: Instant| due.max(drawn + FRAME);
        if self.due.is_some_and(|due| next(due, self.drawn) <= Instant::now()) {
            self.draw(events);
        }
        events.set_control_flow(match self.due {
            Some(due) => ControlFlow::WaitUntil(next(due, self.drawn)),
            None => ControlFlow::Wait,
        });
    }
}
