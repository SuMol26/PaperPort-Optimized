//! La fenêtre : reçoit les évènements du système, fait tourner l'interface et l'affiche.
//!
//! Tout est dessiné par le processeur (`liasse-paint`) puis copié dans la fenêtre. Rien ne
//! dépend de la carte graphique ni de son pilote : l'application réagit pareil sur tous les PC.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use egui::{Context, ViewportBuilder, ViewportId, ViewportInfo};
use egui_winit::accesskit_winit;
use liasse_paint::{Painter, Target};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::window::{Window, WindowId};

use crate::app::App;
use crate::dialog::REDRAWS;

enum Wake {
    /// Un fil a du nouveau à montrer, ou l'interface veut une image plus tard.
    Repaint { at: Instant, pass: u64 },
    Access(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for Wake {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Access(event)
    }
}

type Start = Box<dyn FnOnce(&Context) -> Result<App>>;

/// Ouvre la fenêtre et ne rend la main qu'à sa fermeture.
pub fn run(options: ViewportBuilder, start: impl FnOnce(&Context) -> Result<App> + 'static) -> Result<()> {
    let events = EventLoop::<Wake>::with_user_event().build()?;
    let ctx = Context::default();
    let proxy = events.create_proxy();
    let wake = proxy.clone();
    ctx.set_request_repaint_callback(move |info| {
        if let Some(at) = Instant::now().checked_add(info.delay) {
            let _ = wake.send_event(Wake::Repaint { at, pass: info.current_cumulative_pass_nr });
        }
    });
    let mut runner =
        Runner { ctx, proxy, options, start: Some(Box::new(start)), view: None, next: None, failure: None };
    events.run_app(&mut runner)?;
    runner.failure.map_or(Ok(()), Err)
}

struct Runner {
    ctx: Context,
    proxy: EventLoopProxy<Wake>,
    options: ViewportBuilder,
    start: Option<Start>,
    view: Option<View>,
    /// Moment prévu pour la prochaine image.
    next: Option<Instant>,
    failure: Option<anyhow::Error>,
}

struct View {
    app: App,
    window: Arc<Window>,
    input: egui_winit::State,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    painter: Painter,
    info: ViewportInfo,
    /// Image demandée par nous ; sinon, c'est le système qui a perdu le contenu de la fenêtre.
    asked: bool,
    last: Instant,
    /// Durée minimale entre deux images : inutile d'aller plus vite que l'écran.
    pace: Duration,
}

impl View {
    fn open(events: &ActiveEventLoop, runner: &mut Runner, start: Start) -> Result<Self> {
        let ctx = &runner.ctx;
        // Montrée une fois la première image prête.
        let options = runner.options.clone().with_visible(false);
        let window = Arc::new(egui_winit::create_window(ctx, events, &options)?);
        #[cfg(windows)]
        taskbar_icon(&window, &options);
        let mut input = egui_winit::State::new(
            ctx.clone(),
            ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            // Pas de limite matérielle ici, mais egui en veut une.
            Some(16_384),
        );
        input.init_accesskit(events, &window, runner.proxy.clone());
        let failed = |e: softbuffer::SoftBufferError| anyhow!("affichage impossible : {e}");
        let display = softbuffer::Context::new(window.clone()).map_err(failed)?;
        let surface = softbuffer::Surface::new(&display, window.clone()).map_err(failed)?;
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, ctx, &window, true);
        let painter = Painter::default();
        let mut app = start(ctx)?;
        app.graphics = format!("processeur, {} fils", painter.threads());
        let hertz = window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).unwrap_or(60_000);
        let pace = Duration::from_secs_f64(900.0 / f64::from(hertz.clamp(30_000, 240_000)));
        Ok(Self { app, window, input, surface, painter, info, asked: false, last: Instant::now(), pace })
    }

    fn ask(&mut self) {
        self.asked = true;
        self.window.request_redraw();
    }

    /// Calcule et affiche une image. Rend le délai avant la suivante, ou `None` pour quitter.
    fn paint(&mut self, events: &ActiveEventLoop, ctx: &Context) -> Result<Option<Duration>> {
        let asked = std::mem::take(&mut self.asked);
        let size = self.window.inner_size();
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            // Fenêtre réduite : elle sera redessinée quand elle reviendra.
            return Ok(Some(Duration::MAX));
        };
        self.last = Instant::now();
        egui_winit::update_viewport_info(&mut self.info, ctx, &self.window, false);
        let mut input = self.input.take_egui_input(&self.window);
        input.viewports.insert(ViewportId::ROOT, self.info.clone());
        self.info.events.clear();
        let app = &mut self.app;
        let mut output = ctx.run_ui(input, |ui| {
            app.logic(ui.ctx());
            app.ui(ui);
        });

        let failed = |e: softbuffer::SoftBufferError| anyhow!("affichage impossible : {e}");
        self.surface.resize(width, height).map_err(failed)?;
        let mut buffer = self.surface.buffer_mut().map_err(failed)?;
        let timed = self.app.redraws.as_mut().filter(|times| times.len() < REDRAWS);
        let kept = buffer.age() == 1 && timed.is_none();
        let (columns, rows) = (width.get() as usize, height.get() as usize);
        let target = Target { pixels: &mut buffer, width: columns, height: rows, kept };
        let scale = output.pixels_per_point;
        let changed = self.painter.paint(target, output.shapes, &output.textures_delta, scale, |shapes| {
            ctx.tessellate(shapes, scale)
        });
        output.textures_delta.clear();
        if kept && asked {
            let damage: Vec<_> = changed
                .iter()
                .filter_map(|a| {
                    Some(softbuffer::Rect {
                        x: a.left as u32,
                        y: a.top as u32,
                        width: NonZeroU32::new((a.right - a.left) as u32)?,
                        height: NonZeroU32::new((a.bottom - a.top) as u32)?,
                    })
                })
                .collect();
            if !damage.is_empty() {
                buffer.present_with_damage(&damage).map_err(failed)?;
            }
        } else {
            buffer.present().map_err(failed)?;
        }
        if let Some(times) = timed {
            times.push(self.last.elapsed().as_secs_f64() * 1000.0);
        }

        self.input.handle_platform_output_with_event_loop(&self.window, events, output.platform_output);
        let mut delay = Duration::MAX;
        for (_, viewport) in output.viewport_output {
            delay = delay.min(viewport.repaint_delay);
            egui_winit::process_viewport_commands(
                ctx,
                &mut self.info,
                viewport.commands,
                &self.window,
                &mut Vec::new(),
            );
        }
        Ok((!self.info.close_requested()).then_some(delay))
    }
}

impl Runner {
    /// Prévoit une image, sans dépasser le rythme de l'écran.
    fn plan(&mut self, at: Instant) {
        let Some(view) = &mut self.view else { return };
        let at = at.max(view.last + view.pace);
        if at <= Instant::now() {
            self.next = None;
            view.ask();
        } else if self.next.is_none_or(|next| at < next) {
            self.next = Some(at);
        }
    }

    fn paint(&mut self, events: &ActiveEventLoop) {
        let Some(view) = &mut self.view else { return };
        self.next = None;
        match view.paint(events, &self.ctx) {
            Ok(Some(delay)) => {
                if let Some(at) = Instant::now().checked_add(delay) {
                    self.plan(at);
                }
            }
            Ok(None) => self.close(events),
            Err(error) => {
                self.failure = Some(error);
                self.close(events);
            }
        }
    }

    fn close(&mut self, events: &ActiveEventLoop) {
        if let Some(mut view) = self.view.take() {
            view.window.set_visible(false);
            view.app.on_exit();
        }
        events.exit();
    }
}

impl ApplicationHandler<Wake> for Runner {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        let Some(start) = self.start.take() else { return };
        match View::open(events, self, start) {
            Ok(view) => {
                self.view = Some(view);
                self.paint(events);
                if let Some(view) = &mut self.view {
                    view.window.set_visible(true);
                    view.window.request_redraw();
                }
            }
            Err(error) => {
                self.failure = Some(error);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(view) = &mut self.view else { return };
        match event {
            WindowEvent::RedrawRequested => return self.paint(events),
            WindowEvent::CloseRequested | WindowEvent::Destroyed => return self.close(events),
            _ => {}
        }
        let response = view.input.on_window_event(&view.window, &event);
        match event {
            // Windows garde la main pendant qu'on étire la fenêtre : pas d'attente possible.
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => view.ask(),
            // Le contenu suit la fenêtre tout seul.
            WindowEvent::Moved(_) => {}
            _ if response.repaint => self.plan(Instant::now()),
            _ => {}
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: Wake) {
        match event {
            Wake::Repaint { at, pass } => {
                // Une demande faite pendant une image déjà affichée ne compte plus.
                let current = self.ctx.cumulative_pass_nr_for(ViewportId::ROOT);
                if current == pass || current == pass + 1 {
                    self.plan(at);
                }
            }
            Wake::Access(event) => {
                use accesskit_winit::WindowEvent::*;
                match event.window_event {
                    InitialTreeRequested => self.ctx.enable_accesskit(),
                    AccessibilityDeactivated => self.ctx.disable_accesskit(),
                    ActionRequested(request) => {
                        if let Some(view) = &mut self.view {
                            view.input.on_accesskit_action_request(request);
                        }
                    }
                }
                self.plan(Instant::now());
            }
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        if let Some(at) = self.next
            && at <= Instant::now()
        {
            self.plan(at);
        }
        events.set_control_flow(self.next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

/// Windows distingue l'icône de la barre des tâches de celle de la fenêtre.
#[cfg(windows)]
fn taskbar_icon(window: &Window, options: &ViewportBuilder) {
    use winit::platform::windows::WindowExtWindows;
    if let Some(icon) = &options.icon {
        window.set_taskbar_icon(winit::window::Icon::from_rgba(icon.rgba.clone(), icon.width, icon.height).ok());
    }
}
