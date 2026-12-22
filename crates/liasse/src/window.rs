//! Les fenêtres : reçoit les évènements du système, fait tourner l'interface et l'affiche.
//!
//! Le bureau est la première fenêtre ; chaque document ouvert a la sienne. L'application dit
//! à chaque image quelles fenêtres elle veut, et on les ouvre ou on les ferme ici.
//!
//! Tout est dessiné par le processeur (`liasse-paint`) puis copié dans la fenêtre. Rien ne
//! dépend de la carte graphique ni de son pilote : l'application réagit pareil sur tous les PC.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use egui::{Context, FullOutput, ViewportBuilder, ViewportCommand, ViewportId, ViewportInfo};
use egui_winit::accesskit_winit;
use liasse_paint::{Painter, Target, Textures};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::keyboard::{Key as WinitKey, ModifiersState};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Window, WindowId};

use crate::app::App;
use crate::dialog::REDRAWS;

enum Wake {
    /// Un fil a du nouveau à montrer, ou l'interface veut une image plus tard.
    Repaint { id: ViewportId, at: Instant, pass: u64 },
    Access(accesskit_winit::Event),
}

impl From<accesskit_winit::Event> for Wake {
    fn from(event: accesskit_winit::Event) -> Self {
        Self::Access(event)
    }
}

type Start = Box<dyn FnOnce(&Context) -> Result<App>>;

/// Ouvre le bureau et ne rend la main qu'à sa fermeture.
pub fn run(options: ViewportBuilder, start: impl FnOnce(&Context) -> Result<App> + 'static) -> Result<()> {
    let events = EventLoop::<Wake>::with_user_event().build()?;
    let ctx = Context::default();
    ctx.set_embed_viewports(false);
    let proxy = events.create_proxy();
    let wake = proxy.clone();
    ctx.set_request_repaint_callback(move |info| {
        if let Some(at) = Instant::now().checked_add(info.delay) {
            let _ = wake.send_event(Wake::Repaint { id: info.viewport_id, at, pass: info.current_cumulative_pass_nr });
        }
    });
    let mut runner = Runner {
        ctx,
        proxy,
        options,
        start: Some(Box::new(start)),
        app: None,
        textures: Textures::default(),
        views: Vec::new(),
        born: Instant::now(),
        failure: None,
    };
    events.run_app(&mut runner)?;
    runner.failure.map_or(Ok(()), Err)
}

struct Runner {
    ctx: Context,
    proxy: EventLoopProxy<Wake>,
    options: ViewportBuilder,
    start: Option<Start>,
    app: Option<App>,
    textures: Textures,
    /// Le bureau, puis les documents.
    views: Vec<View>,
    /// Origine du temps, commune à toutes les fenêtres.
    born: Instant,
    failure: Option<anyhow::Error>,
}

struct View {
    id: ViewportId,
    options: ViewportBuilder,
    window: Arc<Window>,
    input: egui_winit::State,
    surface: softbuffer::Surface<Arc<Window>, Arc<Window>>,
    painter: Painter,
    info: ViewportInfo,
    modifiers: ModifiersState,
    /// Image demandée par nous ; sinon, c'est le système qui a perdu le contenu de la fenêtre.
    asked: bool,
    /// Fenêtre tout juste montrée : le système n'a encore rien d'elle.
    fresh: bool,
    /// Dernière fois que la fenêtre a été copiée en entier.
    whole: Instant,
    /// Depuis, seules des zones l'ont été.
    partial: bool,
    last: Instant,
    /// Durée minimale entre deux images : inutile d'aller plus vite que l'écran.
    pace: Duration,
    /// Moment prévu pour la prochaine image.
    next: Option<Instant>,
}

/// Le système peut perdre le contenu d'une fenêtre (veille, écran verrouillé, fenêtre réduite)
/// au moment même où nous en copions une zone, et tenir alors le reste pour bon. Au plus tard
/// après ce délai, la fenêtre est donc recopiée en entier.
const RENEW: Duration = Duration::from_secs(1);

fn failed(error: softbuffer::SoftBufferError) -> anyhow::Error {
    anyhow!("affichage impossible : {error}")
}

impl View {
    fn open(
        events: &ActiveEventLoop,
        ctx: &Context,
        proxy: &EventLoopProxy<Wake>,
        id: ViewportId,
        options: ViewportBuilder,
    ) -> Result<Self> {
        // Montrée une fois la première image prête.
        let window = Arc::new(egui_winit::create_window(ctx, events, &options.clone().with_visible(false))?);
        #[cfg(windows)]
        taskbar_icon(&window, &options);
        let mut input = egui_winit::State::new(
            ctx.clone(),
            id,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            // Pas de limite matérielle ici, mais egui en veut une.
            Some(16_384),
        );
        input.init_accesskit(events, &window, proxy.clone());
        let display = softbuffer::Context::new(window.clone()).map_err(failed)?;
        let surface = softbuffer::Surface::new(&display, window.clone()).map_err(failed)?;
        let mut info = ViewportInfo::default();
        egui_winit::update_viewport_info(&mut info, ctx, &window, true);
        let hertz = window.current_monitor().and_then(|m| m.refresh_rate_millihertz()).unwrap_or(60_000);
        let pace = Duration::from_secs_f64(900.0 / f64::from(hertz.clamp(30_000, 240_000)));
        Ok(Self {
            id,
            options,
            window,
            input,
            surface,
            painter: Painter::default(),
            info,
            modifiers: ModifiersState::empty(),
            asked: false,
            fresh: false,
            whole: Instant::now(),
            partial: false,
            last: Instant::now(),
            pace,
            next: None,
        })
    }

    fn ask(&mut self) {
        self.asked = true;
        self.window.request_redraw();
    }

    /// Prévoit une image, sans dépasser le rythme de l'écran.
    fn plan(&mut self, at: Instant) {
        let at = at.max(self.last + self.pace);
        // Une fenêtre réduite n'est jamais redessinée par le système : voir `about_to_wait`.
        if at <= Instant::now() && !self.hidden() {
            self.next = None;
            self.ask();
        } else if self.next.is_none_or(|next| at < next) {
            self.next = Some(at);
        }
    }

    /// Quand recopier la fenêtre en entier, si seules des zones l'ont été.
    fn renewal(&self) -> Option<Instant> {
        (self.partial && !self.hidden()).then(|| self.whole + RENEW)
    }

    fn hidden(&self) -> bool {
        let size = self.window.inner_size();
        size.width == 0 || size.height == 0 || self.window.is_minimized() == Some(true)
    }

    fn handle(&self) -> isize {
        match self.window.window_handle().map(|h| h.as_raw()) {
            Ok(RawWindowHandle::Win32(handle)) => handle.hwnd.get(),
            _ => 0,
        }
    }

    /// Copie dans la fenêtre le résultat de l'interface.
    fn display(
        &mut self,
        ctx: &Context,
        textures: &Textures,
        output: &mut FullOutput,
        times: Option<&mut Vec<f64>>,
    ) -> Result<()> {
        let size = self.window.inner_size();
        let (Some(width), Some(height)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return Ok(());
        };
        let zones = std::mem::take(&mut self.asked) && !std::mem::take(&mut self.fresh) && self.whole.elapsed() < RENEW;
        self.surface.resize(width, height).map_err(failed)?;
        let mut buffer = self.surface.buffer_mut().map_err(failed)?;
        let kept = buffer.age() == 1 && times.is_none();
        let (columns, rows) = (width.get() as usize, height.get() as usize);
        let target = Target { pixels: &mut buffer, width: columns, height: rows, kept };
        let scale = output.pixels_per_point;
        let shapes = std::mem::take(&mut output.shapes);
        let changed = self.painter.paint(target, shapes, textures, scale, |shapes| ctx.tessellate(shapes, scale));
        if kept && zones {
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
                self.partial = true;
            }
        } else {
            buffer.present().map_err(failed)?;
            (self.whole, self.partial) = (Instant::now(), false);
        }
        if let Some(times) = times {
            times.push(self.last.elapsed().as_secs_f64() * 1000.0);
        }
        Ok(())
    }

    fn command(&mut self, ctx: &Context, commands: Vec<ViewportCommand>) {
        if commands.contains(&ViewportCommand::Focus) && self.window.is_minimized() == Some(true) {
            self.window.set_minimized(false);
        }
        egui_winit::process_viewport_commands(ctx, &mut self.info, commands, &self.window, &mut Vec::new());
    }
}

impl Runner {
    fn position(&self, id: ViewportId) -> Option<usize> {
        self.views.iter().position(|v| v.id == id)
    }

    /// Calcule et affiche une image d'une fenêtre.
    fn paint(&mut self, events: &ActiveEventLoop, index: usize) {
        if let Err(error) = self.try_paint(events, index) {
            self.failure = Some(error);
            self.quit(events);
        }
    }

    fn try_paint(&mut self, events: &ActiveEventLoop, index: usize) -> Result<()> {
        let ctx = self.ctx.clone();
        let Some(app) = &mut self.app else { return Ok(()) };
        let view = &mut self.views[index];
        let id = view.id;
        view.next = None;
        view.last = Instant::now();
        // Réduite, une fenêtre garde ses dimensions pour l'interface.
        if !view.hidden() {
            egui_winit::update_viewport_info(&mut view.info, &ctx, &view.window, false);
        }
        let mut input = view.input.take_egui_input(&view.window);
        input.time = Some(self.born.elapsed().as_secs_f64());
        for view in &self.views {
            input.viewports.insert(view.id, view.info.clone());
        }
        let view = &mut self.views[index];
        view.info.events.clear();
        app.handle = view.handle();
        let mut output = ctx.run_ui(input, |ui| {
            if id == ViewportId::ROOT {
                app.logic(ui.ctx());
                app.ui(ui);
                app.declare_windows(ui.ctx());
            } else {
                app.window_ui(ui, id);
            }
        });
        self.textures.update(&output.textures_delta);
        let times = app.redraws.as_mut().filter(|(owner, times)| *owner == id && times.len() < REDRAWS);
        view.display(&ctx, &self.textures, &mut output, times.map(|(_, times)| times))?;
        self.textures.free(&output.textures_delta);
        output.textures_delta.clear();
        view.input.handle_platform_output_with_event_loop(&view.window, events, output.platform_output);

        let viewports = output.viewport_output;
        if id == ViewportId::ROOT {
            self.views.retain(|v| v.id == ViewportId::ROOT || viewports.contains_key(&v.id));
        }
        for (other, viewport) in viewports {
            if let Some(view) = self.views.iter_mut().find(|v| v.id == other) {
                let mut commands = Vec::new();
                if other != ViewportId::ROOT {
                    // Titre qui change, par exemple.
                    commands = view.options.patch(viewport.builder).0;
                }
                commands.extend(viewport.commands);
                view.command(&ctx, commands);
                if other == id
                    && let Some(at) = Instant::now().checked_add(viewport.repaint_delay)
                {
                    view.plan(at);
                }
            } else if id == ViewportId::ROOT {
                let view = View::open(events, &ctx, &self.proxy, other, viewport.builder)?;
                self.views.push(view);
                self.show(events, self.views.len() - 1);
            }
        }
        if let Some(index) = self.views.iter().position(|v| v.info.close_requested()) {
            self.close(events, index);
        }
        Ok(())
    }

    /// Montre une fenêtre neuve, déjà dessinée.
    fn show(&mut self, events: &ActiveEventLoop, index: usize) {
        self.paint(events, index);
        if let Some(view) = self.views.get_mut(index) {
            view.fresh = true;
            view.window.set_visible(true);
            view.window.focus_window();
            view.window.request_redraw();
        }
    }

    /// La croix : celle d'un document ne ferme que lui, celle du bureau ferme tout.
    fn close(&mut self, events: &ActiveEventLoop, index: usize) {
        let id = self.views[index].id;
        if id == ViewportId::ROOT {
            return self.quit(events);
        }
        if let Some(app) = &mut self.app {
            app.close_window(id);
        }
        // Le bureau revient devant, pas la fenêtre d'un autre programme.
        if self.views[index].window.has_focus() {
            self.views[0].window.focus_window();
        }
        self.views[index].window.set_visible(false);
        self.views.remove(index);
        // Le bureau écrit ce qui reste à écrire, et réapparaît en entier.
        self.views[0].fresh = true;
        self.views[0].plan(Instant::now());
    }

    fn quit(&mut self, events: &ActiveEventLoop) {
        for view in &self.views {
            view.window.set_visible(false);
        }
        if let Some(mut app) = self.app.take() {
            app.on_exit();
        }
        self.views.clear();
        events.exit();
    }
}

impl ApplicationHandler<Wake> for Runner {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        let Some(start) = self.start.take() else { return };
        let opened = View::open(events, &self.ctx, &self.proxy, ViewportId::ROOT, self.options.clone());
        match opened.and_then(|view| Ok((view, start(&self.ctx)?))) {
            Ok((view, mut app)) => {
                app.graphics = format!("processeur, {} fils", view.painter.threads());
                self.views.push(view);
                self.app = Some(app);
                self.show(events, 0);
                // Après le bureau : le document demandé doit passer devant.
                if let Some(app) = &mut self.app {
                    app.open_first();
                }
            }
            Err(error) => {
                self.failure = Some(error);
                events.exit();
            }
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, window: WindowId, event: WindowEvent) {
        let Some(index) = self.views.iter().position(|v| v.window.id() == window) else { return };
        match event {
            WindowEvent::RedrawRequested => return self.paint(events, index),
            WindowEvent::CloseRequested | WindowEvent::Destroyed => return self.close(events, index),
            _ => {}
        }
        let view = &mut self.views[index];
        let response = view.input.on_window_event(&view.window, &event);
        if let WindowEvent::ModifiersChanged(modifiers) = &event {
            view.modifiers = modifiers.state();
        }
        if let WindowEvent::KeyboardInput { event: key, .. } = &event
            && key.state == ElementState::Pressed
            && !key.repeat
            && view.modifiers == ModifiersState::CONTROL
            && matches!(&key.logical_key, WinitKey::Character(c) if c.eq_ignore_ascii_case("v"))
            && let Some(app) = &mut self.app
        {
            app.pasted = Some(view.id);
        }
        match event {
            // Windows garde la main pendant qu'on étire la fenêtre : pas d'attente possible.
            WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } => {
                // Une fenêtre réduite puis rétablie retrouve sa taille, mais pas son contenu.
                view.fresh = true;
                view.ask();
            }
            WindowEvent::Focused(true) | WindowEvent::Occluded(false) => {
                view.fresh = true;
                view.plan(Instant::now());
            }
            // Le contenu suit la fenêtre tout seul.
            WindowEvent::Moved(_) => {}
            _ if response.repaint => view.plan(Instant::now()),
            _ => {}
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: Wake) {
        match event {
            Wake::Repaint { id, at, pass } => {
                // Une demande faite pendant une image déjà affichée ne compte plus.
                let current = self.ctx.cumulative_pass_nr_for(id);
                if (current == pass || current == pass + 1)
                    && let Some(index) = self.position(id)
                {
                    self.views[index].plan(at);
                }
            }
            Wake::Access(event) => {
                use accesskit_winit::WindowEvent::*;
                let view = self.views.iter_mut().find(|v| v.window.id() == event.window_id);
                match event.window_event {
                    InitialTreeRequested => self.ctx.enable_accesskit(),
                    AccessibilityDeactivated => self.ctx.disable_accesskit(),
                    ActionRequested(request) => {
                        if let Some(view) = view {
                            view.input.on_accesskit_action_request(request);
                        }
                    }
                }
                for view in &mut self.views {
                    view.plan(Instant::now());
                }
            }
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let now = Instant::now();
        let due: Vec<_> = self.views.iter().filter(|v| v.next.into_iter().chain(v.renewal()).any(|at| at <= now)).map(|v| v.id).collect();
        for id in due {
            // Dessiner une fenêtre peut en fermer une autre.
            let Some(index) = self.position(id) else { continue };
            if self.views[index].hidden() {
                self.paint(events, index);
            } else {
                self.views[index].plan(now);
            }
        }
        // Une image déjà demandée arrive d'elle-même : pas de réveil pour elle.
        let next = self.views.iter().flat_map(|v| v.next.into_iter().chain(v.renewal().filter(|_| !v.asked))).min();
        events.set_control_flow(next.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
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
