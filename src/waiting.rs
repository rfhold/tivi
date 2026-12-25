//! Grey blocks where results will be, with a glint crossing their dots.

use std::time::{Duration, Instant};

use iced::widget::shader::{self, Action, Viewport};
use iced::{Element, Event, Fill, Rectangle, Size, mouse, window};

/// Quick results show without any blocks before them.
const DELAY: Duration = Duration::from_millis(120);
const FADE: Duration = Duration::from_millis(220);
const SWEEP: f32 = 1.6;
const PITCH: f32 = 6.0;
const RADIUS: f32 = 6.0;
/// The shader has the same number.
const MOST: usize = 96;

/// The shape of what is on its way.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Shape {
    /// Labels with values, under group titles of this height if there are any.
    Rows {
        height: f32,
        gap: f32,
        titles: Option<f32>,
    },
    /// An icon in front of each name.
    Icons { height: f32 },
    /// Large icons with a name under each.
    Tiles {
        columns: usize,
        width: f32,
        height: f32,
        gap: f32,
        icon: f32,
    },
}

pub(crate) fn waiting<'a, M: 'a>(shape: Shape, height: f32) -> Element<'a, M> {
    iced::widget::shader(Waiting(shape))
        .width(Fill)
        .height(height)
        .into()
}

fn block(x: f32, y: f32, width: f32, height: f32) -> Rectangle {
    Rectangle {
        x,
        y,
        width,
        height,
    }
}

impl Shape {
    fn blocks(self, size: Size) -> Vec<Rectangle> {
        // Uneven, like real names.
        const NAMES: [f32; 5] = [168.0, 126.0, 204.0, 144.0, 186.0];
        const VALUES: [f32; 4] = [72.0, 108.0, 54.0, 90.0];
        const SIDE: f32 = 23.0;
        let mut blocks = Vec::new();
        match self {
            Self::Rows {
                height,
                gap,
                titles,
            } => {
                let thick = if height < 40.0 { 12.0 } else { 18.0 };
                let mut top = 0.0;
                for index in 0.. {
                    if let Some(title) = titles.filter(|_| index % 4 == 0) {
                        blocks.push(block(SIDE, top + title - 14.0, 84.0, 12.0));
                        top += title + gap;
                    }
                    if top >= size.height {
                        break;
                    }
                    let y = top + (height - thick) / 2.0;
                    let name = NAMES[index % NAMES.len()].min(size.width * 0.45);
                    let value = VALUES[index % VALUES.len()].min(size.width * 0.25);
                    blocks.push(block(SIDE, y, name, thick));
                    blocks.push(block(size.width - SIDE - value, y, value, thick));
                    top += height + gap;
                }
            }
            Self::Icons { height } => {
                for index in 0..(size.height / height).ceil() as usize {
                    let middle = (index as f32 + 0.5) * height;
                    let name = NAMES[index % NAMES.len()].min(size.width * 0.6);
                    blocks.push(block(12.0, middle - 12.0, 24.0, 24.0));
                    blocks.push(block(50.0, middle - 9.0, name, 18.0));
                }
            }
            Self::Tiles {
                columns,
                width,
                height,
                gap,
                icon,
            } => {
                for index in 0..columns * (size.height / (height + gap)).ceil() as usize {
                    let left = (index % columns) as f32 * (width + gap);
                    let top = (index / columns) as f32 * (height + gap);
                    let middle = left + width / 2.0;
                    let name = (NAMES[index % NAMES.len()] * 0.6).min(width);
                    let above = (height - icon - 46.0) / 2.0;
                    blocks.push(block(middle - icon / 2.0, top + above, icon, icon));
                    let label = top + above + icon + 21.0;
                    blocks.push(block(middle - name / 2.0, label, name, 18.0));
                }
            }
        }
        blocks.retain(|block| block.y < size.height);
        blocks.truncate(MOST);
        blocks
    }
}

struct Waiting(Shape);

#[derive(Debug, Default)]
struct Shown {
    since: Option<Instant>,
    elapsed: Duration,
}

impl<M> shader::Program<M> for Waiting {
    type State = Shown;
    type Primitive = Frame;

    fn update(
        &self,
        shown: &mut Shown,
        event: &Event,
        _: Rectangle,
        _: mouse::Cursor,
    ) -> Option<Action<M>> {
        let Event::Window(window::Event::RedrawRequested(now)) = event else {
            return None;
        };
        let since = *shown.since.get_or_insert(*now);
        shown.elapsed = now.saturating_duration_since(since);
        Some(Action::request_redraw())
    }

    fn draw(&self, shown: &Shown, _: mouse::Cursor, bounds: Rectangle) -> Frame {
        let faded = shown.elapsed.saturating_sub(DELAY).as_secs_f32() / FADE.as_secs_f32();
        Frame {
            blocks: self.0.blocks(bounds.size()),
            glint: (shown.elapsed.as_secs_f32() / SWEEP).fract(),
            opacity: faded.min(1.0),
        }
    }
}

#[derive(Debug)]
struct Frame {
    blocks: Vec<Rectangle>,
    glint: f32,
    opacity: f32,
}

struct Painter {
    pipeline: wgpu::RenderPipeline,
    scene: wgpu::Buffer,
    group: wgpu::BindGroup,
    linear: bool,
}

const SCENE_FLOATS: usize = 12 + MOST * 4;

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
            bounds.x * scale,
            bounds.y * scale,
            bounds.width * scale,
            bounds.height * scale,
            // Whole pixels keep every dot the same shape.
            (PITCH * scale).round(),
            RADIUS * scale,
            self.glint,
            self.opacity,
            self.blocks.len() as f32,
            f32::from(u8::from(painter.linear)),
            0.0,
            0.0,
        ];
        for block in &self.blocks {
            let edges = [block.x, block.y, block.width, block.height];
            scene.extend(edges.map(|edge| (edge * scale).round()));
        }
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
        let (pipeline, scene, group) = crate::curtain::painter(
            device,
            format,
            "waiting",
            include_str!("waiting.wgsl"),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_stay_apart_and_within_the_width() {
        let shapes = [
            Shape::Rows {
                height: 52.0,
                gap: 2.0,
                titles: Some(32.0),
            },
            Shape::Rows {
                height: 29.0,
                gap: 2.0,
                titles: Some(16.0),
            },
            Shape::Icons { height: 38.0 },
            Shape::Tiles {
                columns: 5,
                width: 227.0,
                height: 235.0,
                gap: 10.0,
                icon: 165.0,
            },
        ];
        for shape in shapes {
            let size = Size::new(1176.0, 700.0);
            let blocks = shape.blocks(size);
            assert!((8..MOST).contains(&blocks.len()), "{shape:?}");
            for (index, block) in blocks.iter().enumerate() {
                assert!(block.x >= 0.0 && block.x + block.width <= size.width);
                let clash = blocks[..index].iter().find(|other| block.intersects(other));
                assert!(clash.is_none(), "{shape:?}: {block:?} {clash:?}");
            }
        }
    }
}
