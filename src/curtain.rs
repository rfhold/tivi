//! Dots that close over every display while Tivi changes underneath, and open
//! again on the result.

use std::error::Error;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use iced::widget::shader::{self, Action, Viewport};
use iced::{Color, Element, Event, Fill, Rectangle, Task, mouse, window};
use iced_layershell::reexport::{Anchor, KeyboardInteractivity, Layer};
use iced_layershell::settings::{LayerShellSettings, Settings, StartMode};
use iced_layershell::to_layer_message;

use crate::dots::Grid;

const CLOSE: Duration = Duration::from_millis(520);
const OPEN: Duration = Duration::from_millis(620);
/// Long enough to see what it is changing to.
const HOLD: Duration = Duration::from_millis(350);
/// For a display that is off, and so never draws a frame.
const GIVE_UP: Duration = Duration::from_secs(2);
const PITCH: f32 = 10.0;
/// Dots along a side of the icon. The shader has the same number.
const SIDE: u32 = 26;

type Change = Box<dyn FnOnce() -> Result<(), String> + Send>;

#[to_layer_message(multi)]
#[derive(Debug, Clone)]
enum Message {
    Closed,
    Changed(Result<(), String>),
    Opened,
}

struct Curtain {
    icon: Vec<f32>,
    change: Option<Change>,
    opening: Option<Instant>,
    failed: bool,
}

/// Runs `change` behind the curtain, or without one if it cannot be drawn.
/// It ends the program.
pub(crate) fn over(
    icon: &'static [u8],
    change: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Result<(), Box<dyn Error>> {
    // The start function may be called again, but only one change is made.
    let change: Mutex<Option<Change>> = Mutex::new(Some(Box::new(change)));
    let change: &'static _ = Box::leak(Box::new(change));
    let take = || change.lock().ok().and_then(|mut change| change.take());
    let start = move || {
        let curtain = Curtain {
            icon: Grid::from_svg(icon, SIDE).map_or_else(Vec::new, |grid| grid.alphas()),
            change: take(),
            opening: None,
            failed: false,
        };
        (curtain, after(GIVE_UP, Message::Closed))
    };
    let drawn = iced_layershell::daemon(
        start,
        || "tivi-curtain".to_owned(),
        Curtain::update,
        Curtain::view,
    )
    .style(|_: &Curtain, _: &iced::Theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: Color::WHITE,
    })
    .settings(Settings {
        layer_settings: LayerShellSettings {
            anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            layer: Layer::Overlay,
            exclusive_zone: -1,
            size: Some((0, 0)),
            keyboard_interactivity: KeyboardInteractivity::None,
            start_mode: StartMode::AllScreens,
            ..Default::default()
        },
        ..Default::default()
    })
    .run();
    if let Some(change) = take() {
        if let Err(error) = drawn {
            eprintln!("tivi: no animation: {error}");
        }
        change()?;
    }
    Ok(())
}

fn after(wait: Duration, message: Message) -> Task<Message> {
    Task::perform(tokio::time::sleep(wait), move |()| message.clone())
}

impl Curtain {
    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            // Every display says so, but the first is enough.
            Message::Closed => {
                let Some(change) = self.change.take() else {
                    return Task::none();
                };
                let work = async {
                    let change = tokio::task::spawn_blocking(change);
                    let (changed, ()) = tokio::join!(change, tokio::time::sleep(HOLD));
                    changed.unwrap_or_else(|error| Err(error.to_string()))
                };
                Task::perform(work, Message::Changed)
            }
            Message::Changed(result) => {
                if let Err(error) = result {
                    eprintln!("tivi: {error}");
                    self.failed = true;
                }
                self.opening = Some(Instant::now());
                after(OPEN, Message::Opened)
            }
            Message::Opened => std::process::exit(i32::from(self.failed)),
            _ => Task::none(),
        }
    }

    fn view(&self, _: window::Id) -> Element<'_, Message> {
        iced::widget::shader(self).width(Fill).height(Fill).into()
    }
}

/// When this display showed its first frame, and whether it has closed.
#[derive(Default)]
struct Shown {
    since: Option<Instant>,
    now: Option<Instant>,
    closed: bool,
}

impl Shown {
    fn time(&self) -> Duration {
        match (self.since, self.now) {
            (Some(since), Some(now)) => now.saturating_duration_since(since),
            _ => Duration::ZERO,
        }
    }
}

fn share(passed: Duration, whole: Duration) -> f32 {
    (passed.as_secs_f32() / whole.as_secs_f32()).min(1.0)
}

impl shader::Program<Message> for &Curtain {
    type State = Shown;
    type Primitive = Frame;

    fn update(
        &self,
        shown: &mut Shown,
        event: &Event,
        _: Rectangle,
        _: mouse::Cursor,
    ) -> Option<Action<Message>> {
        let Event::Window(window::Event::RedrawRequested(now)) = event else {
            return None;
        };
        shown.since.get_or_insert(*now);
        shown.now = Some(*now);
        if !shown.closed && shown.time() >= CLOSE {
            shown.closed = true;
            return Some(Action::publish(Message::Closed));
        }
        Some(Action::request_redraw())
    }

    fn draw(&self, shown: &Shown, _: mouse::Cursor, _: Rectangle) -> Frame {
        let opened = self.opening.zip(shown.now).map_or(0.0, |(opening, now)| {
            share(now.saturating_duration_since(opening), OPEN)
        });
        Frame {
            closed: share(shown.time(), CLOSE),
            opened,
            seconds: shown.time().as_secs_f32(),
            icon: self.icon.clone(),
        }
    }
}

#[derive(Debug)]
struct Frame {
    closed: f32,
    opened: f32,
    seconds: f32,
    icon: Vec<f32>,
}

struct Painter {
    pipeline: wgpu::RenderPipeline,
    scene: wgpu::Buffer,
    group: wgpu::BindGroup,
    linear: bool,
}

const SCENE_FLOATS: usize = 8 + (SIDE * SIDE) as usize;

impl shader::Primitive for Frame {
    type Pipeline = Painter;

    fn prepare(
        &self,
        painter: &mut Painter,
        _: &wgpu::Device,
        queue: &wgpu::Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        let scale = viewport.scale_factor();
        let mut scene = vec![
            bounds.width * scale,
            bounds.height * scale,
            // Whole pixels keep every dot the same shape.
            (PITCH * scale).round(),
            0.0,
            self.closed,
            self.opened,
            self.seconds,
            f32::from(u8::from(painter.linear)),
        ];
        scene.extend(&self.icon);
        scene.resize(SCENE_FLOATS, 0.0);
        let bytes: Vec<u8> = scene.into_iter().flat_map(f32::to_le_bytes).collect();
        queue.write_buffer(&painter.scene, 0, &bytes);
    }

    fn draw(&self, painter: &Painter, pass: &mut wgpu::RenderPass<'_>) -> bool {
        pass.set_pipeline(&painter.pipeline);
        pass.set_bind_group(0, &painter.group, &[]);
        pass.draw(0..3, 0..1);
        true
    }
}

impl shader::Pipeline for Painter {
    fn new(device: &wgpu::Device, _: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let (pipeline, scene, group) = painter(
            device,
            format,
            "curtain",
            include_str!("curtain.wgsl"),
            SCENE_FLOATS,
        );
        Self {
            pipeline,
            scene,
            group,
            linear: format.is_srgb(),
        }
    }
}

/// What it takes to fill an area with a shader that reads one buffer of floats.
pub(crate) fn painter(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
    name: &str,
    source: &str,
    floats: usize,
) -> (wgpu::RenderPipeline, wgpu::Buffer, wgpu::BindGroup) {
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some(name),
        source: wgpu::ShaderSource::Wgsl(source.into()),
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(name),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vertex"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            buffers: &[],
        },
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fragment"),
            compilation_options: wgpu::PipelineCompilationOptions::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview: None,
        cache: None,
    });
    let scene = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some(name),
        size: (floats * size_of::<f32>()) as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(name),
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: scene.as_entire_binding(),
        }],
    });
    (pipeline, scene, group)
}
