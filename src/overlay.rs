//! `tivi overlay`: the agent's messages, the volume and app
//! notifications, drawn above every app.
//! It runs apart from the Home screen and never takes input.

mod notices;
mod scene;
mod service;

use std::error::Error;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use crate::{config, device};
use computer_use_dots::{Card, FADE, Rect, SHADOW, Text};
use notices::{Notice, Queue};
use scene::Content;
pub(crate) use service::{PATH, Past, SERVICE};
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState, Region};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{wl_output, wl_shm, wl_surface};
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_registry, delegate_shm,
    registry_handlers,
};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;

const FRAME: Duration = Duration::from_millis(40);
const IDLE: Duration = Duration::from_millis(500);
const LEVEL_TIME: Duration = Duration::from_millis(1800);
const HIDE_LIMIT: Duration = Duration::from_secs(65);

enum Command {
    Show(Content, Duration),
    /// Something else is marking the screen from the first height to the
    /// second, in capture pixels.
    Avoid(f32, f32, Duration),
    Clear,
    Level {
        percent: u32,
        label: String,
    },
    Notify(Notice),
    CloseNotice(u32),
    /// Answers whether anything was on screen.
    Hide(oneshot::Sender<bool>),
    Unhide,
}

/// What each surface is for. Later ones draw above earlier ones.
const STATUS: usize = 0;
const LEVEL: usize = 1;
/// Room for a mark's outline and label beyond the thing it marks.
const MARK_ROOM: f32 = 60.0;

/// Clear of the bar, or of Home's toolbar.
fn toast_top() -> f32 {
    if config::flags().bar { 46.0 } else { 84.0 }
}

const TOAST_GAP: f32 = 8.0;
const TOASTS: usize = 4;
/// How long a toast stays when others are waiting for its place.
const HURRIED: Duration = Duration::from_millis(1500);

/// Why a notification went away, numbered as in the notification protocol.
#[derive(Clone, Copy)]
enum Closed {
    Expired = 1,
    ByApp = 3,
    Dropped = 4,
}

struct Shown {
    content: Content,
    card: Card,
    layer: LayerSurface,
    pool: SlotPool,
    configured: bool,
    /// A still card needs no more frames until it fades out.
    settled: bool,
    started: Instant,
    ends: Instant,
}

struct Screen {
    output: wl_output::WlOutput,
    /// In logical points.
    size: (f32, f32),
    /// Capture pixels per point.
    ratio: f32,
    scale: i32,
}

struct Toast {
    notice: Notice,
    shown: Shown,
}

impl Toast {
    /// Where its plate ends; the card also holds the shadow.
    fn bottom(&self) -> f32 {
        self.shown.card.bounds.y + self.shown.card.bounds.h - SHADOW
    }
}

struct Overlay {
    registry: RegistryState,
    outputs: OutputState,
    compositor: CompositorState,
    shell: LayerShell,
    shm: Shm,
    text: Text,
    slots: [Option<Shown>; 2],
    /// Top and bottom of what to leave free, in capture pixels.
    avoid: Option<(f32, f32, Instant)>,
    /// Top to bottom, oldest first.
    toasts: Vec<Toast>,
    waiting: Queue,
    closed: UnboundedSender<(u32, u32)>,
    hidden: Option<Instant>,
}

pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init(&connection)?;
    let handle = queue.handle();
    let (closed, closings) = unbounded_channel();
    let mut overlay = Overlay {
        registry: RegistryState::new(&globals),
        outputs: OutputState::new(&globals, &handle),
        compositor: CompositorState::bind(&globals, &handle)?,
        shell: LayerShell::bind(&globals, &handle)?,
        shm: Shm::bind(&globals, &handle)?,
        text: Text::default(),
        slots: [const { None }; 2],
        avoid: None,
        toasts: Vec::new(),
        waiting: Queue::default(),
        closed,
        hidden: None,
    };
    queue.roundtrip(&mut overlay)?;
    let (sender, commands) = mpsc::channel();
    service::serve(sender, closings)?;
    loop {
        let wait = if overlay.visible() { FRAME } else { IDLE };
        match commands.recv_timeout(wait) {
            Ok(command) => overlay.handle(command, &handle)?,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Err("the service stopped".into()),
        }
        queue.roundtrip(&mut overlay)?;
        overlay.stack_toasts(&handle);
        overlay.advance()?;
        connection.flush()?;
    }
}

impl Overlay {
    fn visible(&self) -> bool {
        self.hidden.is_none() && self.cards().next().is_some()
    }

    fn cards(&self) -> impl Iterator<Item = &Shown> {
        let toasts = self.toasts.iter().map(|toast| &toast.shown);
        self.slots.iter().flatten().chain(toasts)
    }

    fn cards_mut(&mut self) -> impl Iterator<Item = &mut Shown> {
        let toasts = self.toasts.iter_mut().map(|toast| &mut toast.shown);
        self.slots.iter_mut().flatten().chain(toasts)
    }

    fn handle(
        &mut self,
        command: Command,
        handle: &QueueHandle<Self>,
    ) -> Result<(), Box<dyn Error>> {
        match command {
            Command::Show(content, lifetime) => {
                match self.show(content, lifetime, handle) {
                    Ok(shown) => self.slots[STATUS] = Some(shown),
                    Err(error) => eprintln!("tivi overlay: {error}"),
                }
                self.make_way(handle);
            }
            Command::Avoid(top, bottom, time) => {
                self.avoid = Some((top, bottom, Instant::now() + time));
                self.make_way(handle);
            }
            Command::Clear => self.slots[STATUS] = None,
            Command::Level { percent, label } => {
                if let Err(error) = self.show_level(percent, label, handle) {
                    eprintln!("tivi overlay: {error}");
                }
            }
            Command::Notify(notice) => {
                self.toasts.retain(|toast| toast.notice.id != notice.id);
                if let Some(dropped) = self.waiting.add(notice) {
                    self.close(dropped, Closed::Dropped);
                }
            }
            Command::CloseNotice(id) => {
                let before = self.toasts.len();
                self.toasts.retain(|toast| toast.notice.id != id);
                if self.waiting.remove(id) || self.toasts.len() < before {
                    self.close(id, Closed::ByApp);
                }
            }
            Command::Hide(done) => {
                let was_visible = self.visible();
                self.hidden = Some(Instant::now());
                for shown in self.cards() {
                    if shown.configured {
                        shown.layer.wl_surface().attach(None, 0, 0);
                        shown.layer.commit();
                    }
                }
                for shown in self.cards_mut() {
                    // An unmapped layer surface has to be configured again.
                    shown.configured = false;
                    shown.settled = false;
                }
                let _ = done.send(was_visible);
            }
            Command::Unhide => self.unhide(),
        }
        Ok(())
    }

    fn close(&self, id: u32, why: Closed) {
        let _ = self.closed.send((id, why as u32));
    }

    /// Adds waiting notifications under the stack, and slides the rest up into
    /// the gaps that finished ones leave.
    fn stack_toasts(&mut self, handle: &QueueHandle<Self>) {
        if self.hidden.is_some() {
            return;
        }
        let mut top = toast_top();
        for toast in &mut self.toasts {
            let away = toast.shown.card.bounds.y + SHADOW - top;
            if away > 0.0 {
                // Half the way each frame, and whole points because margins are.
                toast.shown.card.bounds.y -= (away / 2.0).ceil().min(away);
                place(&toast.shown.layer, &toast.shown.card);
                toast.shown.layer.commit();
            }
            top += toast.shown.card.bounds.h - 2.0 * SHADOW + TOAST_GAP;
        }
        if self.waiting.is_empty() {
            return;
        }
        if self.toasts.len() == TOASTS {
            let oldest = &mut self.toasts[0].shown;
            let hurried = (oldest.started + HURRIED).max(Instant::now());
            oldest.ends = oldest.ends.min(hurried + Duration::from_secs_f32(FADE));
            return;
        }
        let Some(notice) = self.waiting.next() else {
            return;
        };
        let content = Content::Toast {
            title: notice.title.clone(),
            body: notice.body.clone(),
            urgent: notice.urgent,
            top: self
                .toasts
                .last()
                .map_or_else(toast_top, |last| last.bottom() + TOAST_GAP),
        };
        match self.show(content, notice.lifetime, handle) {
            Ok(shown) => self.toasts.push(Toast { notice, shown }),
            Err(error) => {
                eprintln!("tivi overlay: {error}");
                self.close(notice.id, Closed::Dropped);
            }
        }
    }

    fn show_level(
        &mut self,
        percent: u32,
        label: String,
        handle: &QueueHandle<Self>,
    ) -> Result<(), Box<dyn Error>> {
        let low = matches!(
            &self.slots[STATUS],
            Some(Shown {
                content: Content::Status { low: false, .. },
                ..
            })
        );
        let content = Content::Level {
            percent,
            label,
            low,
        };
        let shown = self.show(content, LEVEL_TIME, handle)?;
        // Holding the button redraws the card in place instead of blinking.
        match &mut self.slots[LEVEL] {
            Some(old) if old.card.bounds == shown.card.bounds => {
                old.card = shown.card;
                old.settled = false;
                old.started = old
                    .started
                    .min(shown.started - Duration::from_secs_f32(FADE));
                old.ends = shown.ends;
            }
            slot => *slot = Some(shown),
        }
        Ok(())
    }

    /// Moves the status to the bottom when a mark needs its place.
    fn make_way(&mut self, handle: &QueueHandle<Self>) {
        self.avoid.take_if(|(_, _, ends)| *ends <= Instant::now());
        let (Some(status), Some((top, bottom, _))) = (&self.slots[STATUS], self.avoid) else {
            return;
        };
        let mut content = status.content.clone();
        let Content::Status { low, .. } = &mut content else {
            return;
        };
        let ratio = match self.screen() {
            Ok(screen) => screen.ratio,
            Err(_) => return,
        };
        let covered = |card: &Card| covers(card.bounds, top / ratio, bottom / ratio);
        if *low || !covered(&status.card) {
            return;
        }
        *low = true;
        let (started, ends) = (status.started, status.ends);
        match self.show(content, Duration::ZERO, handle) {
            Ok(moved) if !covered(&moved.card) => {
                self.slots[STATUS] = Some(Shown {
                    started,
                    ends,
                    ..moved
                });
            }
            Ok(_) => {}
            Err(error) => eprintln!("tivi overlay: {error}"),
        }
    }

    fn unhide(&mut self) {
        if self.hidden.take().is_some() {
            for shown in self.cards() {
                place(&shown.layer, &shown.card);
                shown.layer.commit();
            }
        }
    }

    fn screen(&self) -> Result<Screen, Box<dyn Error>> {
        let output = self.outputs.outputs().next().ok_or("no display")?;
        let info = self
            .outputs
            .info(&output)
            .ok_or("the display is not ready")?;
        let (width, height) = info.logical_size.ok_or("the display has no size")?;
        let mode = info
            .modes
            .iter()
            .find(|mode| mode.current)
            .ok_or("the display is off")?;
        Ok(Screen {
            output,
            size: (width as f32, height as f32),
            ratio: mode.dimensions.0 as f32 / width as f32,
            scale: info.scale_factor.clamp(1, 4),
        })
    }

    fn show(
        &mut self,
        content: Content,
        lifetime: Duration,
        handle: &QueueHandle<Self>,
    ) -> Result<Shown, Box<dyn Error>> {
        let Screen {
            output,
            size,
            scale,
            ..
        } = self.screen()?;
        let layout = scene::layout(&mut self.text, &content, size, scale as f32);
        let card = Card::new(&mut self.text, layout, size, scale as f32);

        let surface = self.compositor.create_surface(handle);
        let untouchable = Region::new(&self.compositor)?;
        surface.set_input_region(Some(untouchable.wl_region()));
        surface.set_buffer_scale(scale);
        let layer = self.shell.create_layer_surface(
            handle,
            surface,
            Layer::Overlay,
            Some("tivi-overlay"),
            Some(&output),
        );
        place(&layer, &card);
        if self.hidden.is_none() {
            layer.commit();
        }
        let pool = SlotPool::new((card.width * card.height * 8) as usize, &self.shm)?;
        let started = Instant::now();
        Ok(Shown {
            content,
            card,
            layer,
            pool,
            configured: false,
            settled: false,
            started,
            ends: started + lifetime,
        })
    }

    fn advance(&mut self) -> Result<(), Box<dyn Error>> {
        let now = Instant::now();
        for slot in &mut self.slots {
            slot.take_if(|shown| shown.ends <= now);
        }
        let closed = &self.closed;
        self.toasts.retain(|toast| {
            let stays = toast.shown.ends > now;
            if !stays {
                let _ = closed.send((toast.notice.id, Closed::Expired as u32));
            }
            stays
        });
        match self.hidden {
            Some(since) if now - since > HIDE_LIMIT => self.unhide(),
            Some(_) => return Ok(()),
            None => {}
        }
        for shown in self.cards_mut() {
            if shown.configured {
                shown.draw(now)?;
            }
        }
        Ok(())
    }

    fn find(&mut self, layer: &LayerSurface) -> Option<&mut Shown> {
        self.cards_mut().find(|shown| shown.layer == *layer)
    }
}

impl Shown {
    fn draw(&mut self, now: Instant) -> Result<(), Box<dyn Error>> {
        let fade = Duration::from_secs_f32(FADE);
        let steady = now - self.started > fade && self.ends - now > fade;
        if steady && self.settled {
            return Ok(());
        }
        self.settled = steady && !self.card.moves();
        let (width, height) = (self.card.width as i32, self.card.height as i32);
        let (buffer, pixels) =
            self.pool
                .create_buffer(width, height, width * 4, wl_shm::Format::Argb8888)?;
        let (age, left) = (now - self.started, self.ends - now);
        // Wayland buffers are padded past the last row.
        let pixels = &mut pixels[..(width * height * 4) as usize];
        self.card
            .draw(pixels, age.as_secs_f32(), left.as_secs_f32());
        let surface = self.layer.wl_surface();
        buffer.attach_to(surface)?;
        surface.damage_buffer(0, 0, width, height);
        surface.commit();
        Ok(())
    }
}

fn place(layer: &LayerSurface, card: &Card) {
    layer.set_anchor(Anchor::TOP | Anchor::LEFT);
    layer.set_margin(card.bounds.y as i32, 0, 0, card.bounds.x as i32);
    layer.set_size(card.bounds.w as u32, card.bounds.h as u32);
    layer.set_exclusive_zone(-1);
    layer.set_keyboard_interactivity(KeyboardInteractivity::None);
}

/// Whether a card is where a mark from `top` to `bottom` is drawn.
fn covers(card: Rect, top: f32, bottom: f32) -> bool {
    card.y + SHADOW < bottom + MARK_ROOM && top - MARK_ROOM < card.y + card.h - SHADOW
}

impl LayerShellHandler for Overlay {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface) {
        for slot in &mut self.slots {
            slot.take_if(|shown| shown.layer == *layer);
        }
        self.toasts.retain(|toast| toast.shown.layer != *layer);
    }

    fn configure(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        layer: &LayerSurface,
        _: LayerSurfaceConfigure,
        _: u32,
    ) {
        let hidden = self.hidden.is_some();
        if let Some(shown) = self.find(layer) {
            shown.configured = !hidden;
        }
    }
}

impl CompositorHandler for Overlay {
    fn scale_factor_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: i32,
    ) {
    }
    fn transform_changed(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: wl_output::Transform,
    ) {
    }
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
    fn surface_leave(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &wl_surface::WlSurface,
        _: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for Overlay {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.outputs
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl ShmHandler for Overlay {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for Overlay {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry
    }
    registry_handlers![OutputState];
}

delegate_compositor!(Overlay);
delegate_layer!(Overlay);
delegate_output!(Overlay);
delegate_registry!(Overlay);
delegate_shm!(Overlay);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_needs_room_around_what_it_marks() {
        let status = Rect {
            x: 500.0,
            y: 17.0,
            w: 280.0,
            h: 130.0,
        };
        assert!(covers(status, 0.0, 30.0));
        assert!(covers(status, 170.0, 200.0));
        assert!(!covers(status, 190.0, 260.0));
        assert!(covers(status, 0.0, 720.0));
    }
}
