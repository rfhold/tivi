//! What the overlay draws. The look follows Hex's Dot scope indicator (MIT):
//! dots, near-black plates, and a colour per speaker. Notes read like callouts
//! on a design spec: one steady hairline of dots and a small label.

use std::f32::consts::{FRAC_PI_2, PI};
use std::sync::Arc;

use cosmic_text::{Attrs, Buffer, Color, Family, FontSystem, Metrics, Shaping, SwashCache, Weight};

const PILL_PITCH: f32 = 2.6;
const LINE_PITCH: f32 = 3.2;
const LINE_POWER: f32 = 0.72;
/// From what a note marks to its outline, and from there to its label.
const GAP: f32 = 6.0;
const LEADER: f32 = 30.0;
/// From the middle of a pointed-at thing to the dot.
const STANDOFF: f32 = 14.0;
const PILL: (f32, f32) = (76.0, 26.0);
/// Where Hex draws its own indicator, so ours takes over in place.
const PILL_MIDDLE: f32 = 52.0;
const EDGE: f32 = 24.0;
const TEXT_WIDTH: f32 = 700.0;
const PLATE: [f32; 4] = [17.0 / 255.0, 17.0 / 255.0, 20.0 / 255.0, 0.94];
pub(super) const FADE: f32 = 0.2;

type Rgb = [f32; 3];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Tone {
    You,
    Agent,
    Failed,
}

impl Tone {
    fn colors(self) -> (Rgb, Rgb) {
        match self {
            Self::You => ([0.86, 0.83, 0.77], [0.98, 0.96, 0.92]),
            Self::Agent => ([0.70, 0.78, 0.90], [0.92, 0.95, 1.0]),
            Self::Failed => ([1.0, 0.38, 0.31], [1.0, 0.66, 0.6]),
        }
    }
}

/// Logical points on the output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    fn grow(self, by: f32) -> Self {
        Self {
            x: self.x - by,
            y: self.y - by,
            w: self.w + by * 2.0,
            h: self.h + by * 2.0,
        }
    }

    fn union(self, other: Self) -> Self {
        let (x, y) = (self.x.min(other.x), self.y.min(other.y));
        Self {
            x,
            y,
            w: (self.x + self.w).max(other.x + other.w) - x,
            h: (self.y + self.h).max(other.y + other.h) - y,
        }
    }

    pub(super) fn overlaps(self, other: Self) -> bool {
        self.x < other.x + other.w
            && other.x < self.x + self.w
            && self.y < other.y + other.h
            && other.y < self.y + self.h
    }

    fn within(self, screen: (f32, f32)) -> Self {
        let (x, y) = (self.x.max(0.0).floor(), self.y.max(0.0).floor());
        Self {
            x,
            y,
            w: ((self.x + self.w).min(screen.0).ceil() - x).max(1.0),
            h: ((self.y + self.h).min(screen.1).ceil() - y).max(1.0),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Content {
    /// The pill with a message under it: at the top, or `low` to clear a note.
    Status {
        tone: Tone,
        pill: bool,
        low: bool,
        text: String,
    },
    /// An app's notification, with its plate's top edge at `top`.
    Toast {
        title: String,
        body: String,
        urgent: bool,
        top: f32,
    },
    /// The volume, or `low` to clear something at the top.
    Level {
        percent: u32,
        muted: bool,
        low: bool,
    },
    Highlight {
        area: Rect,
        text: String,
    },
    Point {
        tip: (f32, f32),
        text: String,
    },
}

#[derive(Clone, Copy)]
enum Light {
    Fixed(f32),
    /// Brightens as a glint crosses the card. Only the agent's notes use it.
    Glint(f32),
    Pill {
        x: f32,
        dy: f32,
        failed: bool,
    },
}

struct Dot {
    x: f32,
    y: f32,
    pitch: f32,
    light: Light,
}

/// How a message is set.
struct Type {
    size: f32,
    line: f32,
    pad: (f32, f32),
    radius: f32,
}

const MESSAGE: Type = Type {
    size: 18.0,
    line: 24.0,
    pad: (16.0, 8.0),
    radius: 14.0,
};
const TOAST: Type = Type {
    size: 16.0,
    line: 21.0,
    pad: (0.0, 0.0),
    radius: 0.0,
};
const NOTE: Type = Type {
    size: 15.0,
    line: 20.0,
    pad: (10.0, 5.0),
    radius: 8.0,
};

pub(super) struct Text {
    fonts: FontSystem,
    cache: SwashCache,
}

impl Text {
    pub(super) fn new() -> Self {
        Self {
            fonts: FontSystem::new(),
            cache: SwashCache::new(),
        }
    }

    fn layout(&mut self, text: &str, style: &Type, width: f32, scale: f32) -> Buffer {
        let mut buffer = Buffer::new(
            &mut self.fonts,
            Metrics::new(style.size * scale, style.line * scale),
        );
        buffer.set_size(&mut self.fonts, Some(width * scale), None);
        let attrs = Attrs::new()
            .family(Family::SansSerif)
            .weight(Weight::MEDIUM);
        buffer.set_text(&mut self.fonts, text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.fonts, false);
        buffer
    }
}

const INK: Color = Color::rgb(241, 243, 247);
const FAINT: Color = Color::rgb(149, 153, 162);
const TOAST_WIDTH: f32 = 330.0;
const TOAST_EDGE: f32 = 28.0;
/// How far a plate's shadow reaches.
pub(super) const SHADOW: f32 = 22.0;
const LEVEL: (f32, f32) = (330.0, 42.0);

/// Set words and where their top left corner goes.
struct Words {
    buffer: Buffer,
    at: (f32, f32),
    ink: Color,
}

/// Everything on a card, in logical points on the screen.
struct Layout {
    tone: Tone,
    dots: Vec<Dot>,
    line: Vec<(f32, f32)>,
    plates: Vec<(Rect, f32)>,
    words: Vec<Words>,
}

/// Premultiplied BGRA pixels covering `bounds` at `scale`.
pub(super) struct Card {
    pub bounds: Rect,
    pub width: u32,
    pub height: u32,
    scale: f32,
    tone: Tone,
    still: Arc<Vec<u8>>,
    dots: Vec<Dot>,
}

impl Card {
    pub(super) fn new(text: &mut Text, content: &Content, screen: (f32, f32), scale: u32) -> Self {
        let scale = scale as f32;
        let layout = match content {
            Content::Toast {
                title,
                body,
                urgent,
                top,
            } => toast(text, (title, body), *urgent, *top, screen, scale),
            Content::Level {
                percent,
                muted,
                low,
            } => level(text, *percent, *muted, *low, screen, scale),
            _ => message(text, content, screen, scale),
        };
        Self::compose(text, layout, screen, scale)
    }

    fn compose(text: &mut Text, layout: Layout, screen: (f32, f32), scale: f32) -> Self {
        let Layout {
            tone,
            mut dots,
            line,
            plates,
            words,
        } = layout;
        let bounds = plates
            .iter()
            .map(|(area, _)| area.grow(SHADOW))
            .chain(dots.iter().map(|dot| {
                Rect {
                    x: dot.x,
                    y: dot.y,
                    w: 0.0,
                    h: 0.0,
                }
                .grow(18.0)
            }))
            .reduce(Rect::union)
            .unwrap_or(Rect {
                x: 0.0,
                y: 0.0,
                w: 1.0,
                h: 1.0,
            })
            .within(screen);
        for dot in &mut dots {
            dot.x -= bounds.x;
            dot.y -= bounds.y;
        }
        let (width, height) = ((bounds.w * scale) as u32, (bounds.h * scale) as u32);
        let mut still = vec![0; width as usize * height as usize * 4];
        let mut canvas = Canvas {
            pixels: &mut still,
            width: width as i32,
            height: height as i32,
        };
        // A soft dark bed keeps the dots readable over bright video.
        let bed = bed(&line, bounds, scale, canvas.width, canvas.height);
        for (pixel, shade) in canvas.pixels.chunks_exact_mut(4).zip(bed) {
            blend(pixel, [PLATE[0], PLATE[1], PLATE[2]], shade * 0.7);
        }
        for (area, radius) in plates {
            canvas.plate(area, radius, bounds, scale);
        }
        for Words { buffer, at, ink } in words {
            let left = ((at.0 - bounds.x) * scale) as i32;
            let top = ((at.1 - bounds.y) * scale) as i32;
            buffer.draw(
                &mut text.fonts,
                &mut text.cache,
                ink,
                |x, y, w, h, color| {
                    let rgb = [color.r(), color.g(), color.b()].map(|part| part as f32 / 255.0);
                    for (dx, dy) in
                        (0..h as i32).flat_map(|dy| (0..w as i32).map(move |dx| (dx, dy)))
                    {
                        canvas.blend(left + x + dx, top + y + dy, rgb, color.a() as f32 / 255.0);
                    }
                },
            );
        }
        Self {
            bounds,
            width,
            height,
            scale,
            tone,
            still: Arc::new(still),
            dots,
        }
    }

    /// Whether the card keeps moving once it has faded in.
    pub(super) fn moves(&self) -> bool {
        self.dots
            .iter()
            .any(|dot| !matches!(dot.light, Light::Fixed(_)))
    }

    /// Draws the frame `age` seconds in, `left` seconds before it goes.
    pub(super) fn draw(&self, pixels: &mut [u8], age: f32, left: f32) {
        pixels.copy_from_slice(&self.still);
        let mut canvas = Canvas {
            pixels,
            width: self.width as i32,
            height: self.height as i32,
        };
        let (base, core) = self.tone.colors();
        for dot in &self.dots {
            let power = match dot.light {
                Light::Fixed(power) => power,
                Light::Glint(power) => {
                    power + 0.4 * power * shimmer(dot.x + dot.y * 0.4, self.bounds, age)
                }
                Light::Pill { x, dy, failed } => pill_power(x, dy, failed, age),
            };
            let lit = (power * power * 1.1).min(0.9);
            let color = std::array::from_fn(|n| base[n] + (core[n] - base[n]) * lit);
            let radius = (0.25 + 0.17 * power.powf(0.6)) * dot.pitch * self.scale;
            let (x, y) = (dot.x * self.scale, dot.y * self.scale);
            if power > 0.4 {
                canvas.disc(x, y, radius * 2.2, color, 0.13 * power * power);
            }
            canvas.disc(x, y, radius, color, 0.07 + 0.89 * power.powf(0.9));
        }
        let opacity = (age / FADE).min(left / FADE).clamp(0.0, 1.0);
        if opacity < 1.0 {
            let opacity = (opacity * 256.0) as u32;
            for part in canvas.pixels.iter_mut() {
                *part = (*part as u32 * opacity / 256) as u8;
            }
        }
    }
}

/// What the agent says or marks.
fn message(text: &mut Text, content: &Content, screen: (f32, f32), scale: f32) -> Layout {
    let mut dots = Vec::new();
    let mut line = Vec::new();
    let mut plates = Vec::new();
    let style = if matches!(content, Content::Status { .. }) {
        MESSAGE
    } else {
        NOTE
    };
    let (tone, words) = match content {
        Content::Status { tone, text, .. } => (*tone, text),
        Content::Highlight { text, .. } | Content::Point { text, .. } => (Tone::Agent, text),
        Content::Toast { .. } | Content::Level { .. } => unreachable!("set elsewhere"),
    };
    let label = (!words.is_empty()).then(|| {
        let buffer = text.layout(words, &style, TEXT_WIDTH.min(screen.0 - 120.0), scale);
        let (mut width, mut lines) = (0.0_f32, 0);
        for run in buffer.layout_runs() {
            width = width.max(run.line_w);
            lines += 1;
        }
        let size = (
            (width / scale).ceil() + style.pad.0 * 2.0,
            lines as f32 * style.line + style.pad.1 * 2.0,
        );
        (buffer, size)
    });
    let size = label.as_ref().map_or((0.0, 0.0), |(_, size)| *size);
    let place = |middle: f32, top: f32| Rect {
        x: (middle - size.0 / 2.0)
            .min(screen.0 - EDGE - size.0)
            .max(EDGE),
        y: top.min(screen.1 - EDGE - size.1).max(EDGE),
        w: size.0,
        h: size.1,
    };
    let label_at = match content {
        Content::Status {
            tone, pill, low, ..
        } => {
            let middle = if *low {
                screen.1 - EDGE - size.1 - 21.0
            } else {
                PILL_MIDDLE
            };
            if *pill {
                let area = Rect {
                    x: (screen.0 - PILL.0) / 2.0,
                    y: middle - PILL.1 / 2.0,
                    w: PILL.0,
                    h: PILL.1,
                };
                plates.push((area, PILL.1 / 2.0));
                pill_dots(&mut dots, (screen.0 / 2.0, middle), *tone == Tone::Failed);
            }
            place(screen.0 / 2.0, middle + 21.0)
        }
        Content::Highlight { area, .. } => {
            let ring = area.grow(GAP);
            let (left, top) = (ring.x.max(4.0), ring.y.max(4.0));
            let ring = Rect {
                x: left,
                y: top,
                w: ((ring.x + ring.w).min(screen.0 - 4.0) - left).max(16.0),
                h: ((ring.y + ring.h).min(screen.1 - 4.0) - top).max(16.0),
            };
            line = outline(ring, 8.0);
            let below = ring.y + ring.h + GAP + 2.0;
            let above = ring.y - GAP - 2.0 - size.1;
            let top = if below + size.1 <= screen.1 - EDGE {
                below
            } else if above >= EDGE {
                above
            } else {
                ring.y + ring.h - GAP - 2.0 - size.1
            };
            // Set flush with the outline's left edge, as on a spec.
            place(ring.x + size.0 / 2.0, top)
        }
        Content::Point { tip, .. } => {
            let tip = (
                tip.0.clamp(8.0, screen.0 - 8.0),
                tip.1.clamp(8.0, screen.1 - 8.0),
            );
            let toward = |at: f32, length: f32| if at < length / 2.0 { 1.0 } else { -1.0 };
            // The label hangs above or below, or beside at the screen's sides.
            let sideways = tip.0 < EDGE + 12.0 || tip.0 > screen.0 - EDGE - 12.0;
            let way = if sideways {
                (toward(tip.0, screen.0), 0.0)
            } else {
                (0.0, toward(tip.1, screen.1))
            };
            // Stop short, so the mark never covers a small icon.
            let tip = (tip.0 + way.0 * STANDOFF, tip.1 + way.1 * STANDOFF);
            let steps = (LEADER / LINE_PITCH) as usize;
            line = (3..=steps)
                .map(|step| step as f32 * LINE_PITCH)
                .map(|far| (tip.0 + way.0 * far, tip.1 + way.1 * far))
                .collect();
            plates.push((
                Rect {
                    x: tip.0,
                    y: tip.1,
                    w: 0.0,
                    h: 0.0,
                }
                .grow(6.0),
                6.0,
            ));
            dots.push(Dot {
                x: tip.0,
                y: tip.1,
                pitch: 7.0,
                light: Light::Glint(1.0),
            });
            let far = LEADER + 3.0;
            place(
                tip.0 + way.0 * (far + size.0 / 2.0),
                tip.1 + way.1 * (far + size.1 / 2.0) - size.1 / 2.0,
            )
        }
        Content::Toast { .. } | Content::Level { .. } => unreachable!("set elsewhere"),
    };
    dots.extend(line.iter().map(|at| Dot {
        x: at.0,
        y: at.1,
        pitch: LINE_PITCH,
        light: Light::Glint(LINE_POWER),
    }));
    if label.is_some() {
        plates.push((label_at, style.radius));
    }
    let words = label.map(|(buffer, _)| Words {
        buffer,
        at: (label_at.x + style.pad.0, label_at.y + style.pad.1),
        ink: INK,
    });
    Layout {
        tone,
        dots,
        line,
        plates,
        words: words.into_iter().collect(),
    }
}

/// Lays out `words` and measures them.
fn set(text: &mut Text, words: &str, style: &Type, width: f32, scale: f32) -> (Buffer, (f32, f32)) {
    let buffer = text.layout(words, style, width, scale);
    let (mut width, mut lines) = (0.0_f32, 0);
    for run in buffer.layout_runs() {
        width = width.max(run.line_w);
        lines += 1;
    }
    let size = ((width / scale).ceil(), lines as f32 * style.line);
    (buffer, size)
}

/// A small plate at the right edge with a column of dots in the app's tone.
fn toast(
    text: &mut Text,
    (title, body): (&str, &str),
    urgent: bool,
    top: f32,
    screen: (f32, f32),
    scale: f32,
) -> Layout {
    const INSET: f32 = 34.0;
    let width = TOAST_WIDTH - INSET - 14.0;
    let lines: Vec<_> = [(title, 48, &TOAST, INK), (body, 84, &NOTE, FAINT)]
        .into_iter()
        .filter(|(line, ..)| !line.is_empty())
        .map(|(line, limit, style, ink)| {
            let line = shorten(line, limit);
            (set(text, &line, style, width, scale), ink)
        })
        .collect();
    let tall: f32 = lines.iter().map(|((_, size), _)| size.1).sum();
    let plate = Rect {
        x: screen.0 - TOAST_EDGE - TOAST_WIDTH,
        y: top,
        w: TOAST_WIDTH,
        h: tall + 18.0,
    };
    let rows = ((plate.h - 18.0) / 5.0) as usize;
    let first = plate.y + (plate.h - (rows - 1) as f32 * 5.0) / 2.0;
    let dots = (0..rows)
        .flat_map(|row| [0.0, 1.0].map(|column| (row, column)))
        .map(|(row, column)| Dot {
            x: plate.x + 14.0 + column * 5.0,
            y: first + row as f32 * 5.0,
            pitch: 4.4,
            light: Light::Fixed(0.62),
        })
        .collect();
    let mut at = (plate.x + INSET, plate.y + 9.0);
    let mut words = Vec::new();
    for ((buffer, size), ink) in lines {
        words.push(Words { buffer, at, ink });
        at.1 += size.1;
    }
    Layout {
        tone: if urgent { Tone::Failed } else { Tone::Agent },
        dots,
        line: Vec::new(),
        plates: vec![(plate, 12.0)],
        words,
    }
}

fn shorten(words: &str, limit: usize) -> String {
    match words.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", words[..end].trim_end()),
        None => words.to_owned(),
    }
}

/// Five rows of dots filled to the volume. Its size never changes, so it can
/// be redrawn in place.
fn level(
    text: &mut Text,
    percent: u32,
    muted: bool,
    low: bool,
    screen: (f32, f32),
    scale: f32,
) -> Layout {
    const COLUMNS: u32 = 46;
    let middle = if low {
        screen.1 - EDGE - LEVEL.1 / 2.0
    } else {
        PILL_MIDDLE
    };
    let plate = Rect {
        x: ((screen.0 - LEVEL.0) / 2.0).floor(),
        y: middle - LEVEL.1 / 2.0,
        w: LEVEL.0,
        h: LEVEL.1,
    };
    let filled = if muted { 0 } else { percent.min(100) * COLUMNS };
    let dots = (0..COLUMNS)
        .flat_map(|column| (0..5).map(move |row| (column, row)))
        .map(|(column, row)| {
            let off = row as f32 - 2.0;
            Dot {
                x: plate.x + 20.0 + column as f32 * 5.0,
                y: middle + off * 5.0,
                pitch: 4.4,
                light: Light::Fixed(if column * 100 < filled {
                    1.0 - off.abs() * 0.2
                } else {
                    0.12
                }),
            }
        })
        .collect();
    let label = if muted {
        "Muted".into()
    } else {
        format!("{percent}%")
    };
    let (buffer, size) = set(text, &label, &NOTE, LEVEL.0, scale);
    let words = vec![Words {
        buffer,
        at: (plate.x + plate.w - 18.0 - size.0, middle - size.1 / 2.0),
        ink: INK,
    }];
    Layout {
        tone: Tone::You,
        dots,
        line: Vec::new(),
        plates: vec![(plate, LEVEL.1 / 2.0)],
        words,
    }
}

/// A glint that crosses the card every few seconds, and rests in between.
fn shimmer(at: f32, bounds: Rect, age: f32) -> f32 {
    const EVERY: f32 = 3.2;
    const SPEED: f32 = 1.6;
    const HALF: f32 = 38.0;
    let span = bounds.w + bounds.h * 0.4 + HALF * 4.0;
    let middle = (age % EVERY) / SPEED * span - HALF * 2.0;
    (-((at - middle) / HALF).powi(2)).exp()
}

fn pill_dots(dots: &mut Vec<Dot>, middle: (f32, f32), failed: bool) {
    let round = PILL.1 / 2.0;
    for (column, row) in (0..29).flat_map(|column| (0..9).map(move |row| (column, row))) {
        let x = (column as f32 - 14.0) * PILL_PITCH;
        let dy = (row as f32 - 4.0) * PILL_PITCH;
        let past = (x.abs() - (PILL.0 / 2.0 - round)).max(0.0);
        if past.hypot(dy) > round - 1.8 {
            continue;
        }
        dots.push(Dot {
            x: middle.0 + x,
            y: middle.1 + dy,
            pitch: PILL_PITCH,
            light: Light::Pill { x, dy, failed },
        });
    }
}

fn pill_power(x: f32, dy: f32, failed: bool, age: f32) -> f32 {
    let bump = |offset: f32, width: f32| (-(offset / width).powi(2)).exp();
    if failed {
        return bump(dy, 1.6) * (0.55 + 0.45 * (x / 9.0 - age * 2.0).cos());
    }
    let wave = 5.0 * (x / PILL.0 * PI * 3.2 - age * 4.0).sin();
    bump(dy - wave, 1.7).max(bump(dy + wave, 1.7) * 0.55)
}

/// Points along a rounded outline, clockwise from the top edge's right end.
fn outline(area: Rect, radius: f32) -> Vec<(f32, f32)> {
    let straight = [area.w - radius * 2.0, area.h - radius * 2.0];
    let arc = radius * FRAC_PI_2;
    let total = 2.0 * (straight[0] + straight[1]) + 4.0 * arc;
    let count = (total / LINE_PITCH).round().max(1.0) as usize;
    let (right, bottom) = (area.x + area.w - radius, area.y + area.h - radius);
    let (left, top) = (area.x + radius, area.y + radius);
    let corners = [(right, top), (right, bottom), (left, bottom), (left, top)];
    (0..count)
        .map(|n| {
            let mut distance = n as f32 / count as f32 * total;
            for (quarter, corner) in corners.iter().enumerate() {
                let facing = -FRAC_PI_2 + quarter as f32 * FRAC_PI_2;
                let length = straight[quarter % 2];
                let (angle, short) = if distance < length {
                    (facing, length - distance)
                } else if distance < length + arc || quarter == 3 {
                    (facing + (distance - length) / radius, 0.0)
                } else {
                    distance -= length + arc;
                    continue;
                };
                let normal = (angle.cos(), angle.sin());
                return (
                    corner.0 + normal.0 * radius + normal.1 * short,
                    corner.1 + normal.1 * radius - normal.0 * short,
                );
            }
            unreachable!("the last corner takes what is left")
        })
        .collect()
}

fn bed(line: &[(f32, f32)], bounds: Rect, scale: f32, width: i32, height: i32) -> Vec<f32> {
    let mut shades = vec![0.0_f32; width as usize * height as usize];
    let (solid, reach) = (1.5 * scale, 4.5 * scale);
    for point in line {
        let x = (point.0 - bounds.x) * scale;
        let y = (point.1 - bounds.y) * scale;
        for row in span(y, reach, height) {
            for column in span(x, reach, width) {
                let distance = (column as f32 + 0.5 - x).hypot(row as f32 + 0.5 - y);
                let near = 1.0 - ((distance - solid) / (reach - solid)).clamp(0.0, 1.0);
                let shade = &mut shades[row as usize * width as usize + column as usize];
                *shade = shade.max(near * near * (3.0 - 2.0 * near));
            }
        }
    }
    shades
}

fn span(middle: f32, reach: f32, limit: i32) -> std::ops::Range<i32> {
    ((middle - reach).floor() as i32).clamp(0, limit)
        ..((middle + reach).ceil() as i32).clamp(0, limit)
}

fn blend(pixel: &mut [u8], color: Rgb, alpha: f32) {
    if alpha <= 0.002 {
        return;
    }
    let alpha = alpha.min(1.0);
    for (part, source) in pixel.iter_mut().zip([color[2], color[1], color[0], 1.0]) {
        *part = (source * alpha * 255.0 + *part as f32 * (1.0 - alpha) + 0.5) as u8;
    }
}

struct Canvas<'a> {
    pixels: &'a mut [u8],
    width: i32,
    height: i32,
}

impl Canvas<'_> {
    fn blend(&mut self, x: i32, y: i32, color: Rgb, alpha: f32) {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            let at = (y as usize * self.width as usize + x as usize) * 4;
            blend(&mut self.pixels[at..at + 4], color, alpha);
        }
    }

    fn disc(&mut self, x: f32, y: f32, radius: f32, color: Rgb, alpha: f32) {
        for row in span(y, radius + 1.0, self.height) {
            for column in span(x, radius + 1.0, self.width) {
                let distance = (column as f32 + 0.5 - x).hypot(row as f32 + 0.5 - y);
                let cover = (radius - distance + 0.5).clamp(0.0, 1.0);
                self.blend(column, row, color, alpha * cover);
            }
        }
    }

    fn plate(&mut self, area: Rect, radius: f32, bounds: Rect, scale: f32) {
        let half = (area.w / 2.0, area.h / 2.0);
        let middle = (area.x - bounds.x + half.0, area.y - bounds.y + half.1);
        let distance = |x: f32, y: f32| {
            let q = (
                (x - middle.0).abs() - half.0 + radius,
                (y - middle.1).abs() - half.1 + radius,
            );
            q.0.max(0.0).hypot(q.1.max(0.0)) + q.0.max(q.1).min(0.0) - radius
        };
        let color = [PLATE[0], PLATE[1], PLATE[2]];
        for row in span(middle.1 * scale, (half.1 + 22.0) * scale, self.height) {
            for column in span(middle.0 * scale, (half.0 + 22.0) * scale, self.width) {
                let (x, y) = ((column as f32 + 0.5) / scale, (row as f32 + 0.5) / scale);
                let edge = distance(x, y);
                let shadow = 0.5 - 0.5 * (distance(x, y - 3.0) / 6.5).tanh();
                self.blend(column, row, [0.0; 3], 0.5 * shadow);
                self.blend(
                    column,
                    row,
                    color,
                    PLATE[3] * (0.5 - edge * scale).clamp(0.0, 1.0),
                );
                let rim = (0.5 - ((edge + 0.3).abs() - 0.3) * scale).clamp(0.0, 1.0);
                self.blend(column, row, [1.0; 3], 0.11 * rim);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: (f32, f32) = (1280.0, 720.0);

    fn inside(card: &Card) {
        let bounds = card.bounds;
        assert!(bounds.x >= 0.0 && bounds.y >= 0.0, "{bounds:?}");
        assert!(bounds.x + bounds.w <= SCREEN.0 && bounds.y + bounds.h <= SCREEN.1);
        assert_eq!(card.still.len(), (card.width * card.height * 4) as usize);
    }

    #[test]
    fn cards_stay_on_screen_wherever_they_point() {
        let mut text = Text::new();
        for (x, y) in [
            (0.0, 0.0),
            (1280.0, 720.0),
            (640.0, 360.0),
            (1279.0, 0.0),
            (0.0, 719.0),
        ] {
            let words = "A note that is long enough to need placing".to_owned();
            let area = Rect {
                x,
                y,
                w: 80.0,
                h: 40.0,
            };
            for content in [
                Content::Highlight {
                    area,
                    text: words.clone(),
                },
                Content::Point {
                    tip: (x, y),
                    text: words.clone(),
                },
            ] {
                let card = Card::new(&mut text, &content, SCREEN, 2);
                inside(&card);
                let mut frame = vec![0; card.still.len()];
                card.draw(&mut frame, 1.0, 1.0);
                assert!(
                    frame
                        .chunks_exact(4)
                        .all(|p| p[..3].iter().all(|part| *part <= p[3]))
                );
            }
        }
        let full = Rect {
            x: 0.0,
            y: 0.0,
            w: 1280.0,
            h: 720.0,
        };
        inside(&Card::new(
            &mut text,
            &Content::Highlight {
                area: full,
                text: "All".into(),
            },
            SCREEN,
            1,
        ));
    }

    #[test]
    fn long_messages_wrap() {
        let mut text = Text::new();
        let mut status = |words: &str| {
            let content = Content::Status {
                tone: Tone::Agent,
                pill: true,
                low: false,
                text: words.into(),
            };
            Card::new(&mut text, &content, SCREEN, 1).bounds
        };
        let (short, long) = (status("Done"), status(&"word ".repeat(60)));
        assert!(long.h > short.h + MESSAGE.line);
        assert!(long.w <= TEXT_WIDTH + 32.0 + 44.0 + 2.0);
    }

    #[test]
    fn outlines_close_evenly() {
        let path = outline(
            Rect {
                x: 10.0,
                y: 20.0,
                w: 200.0,
                h: 100.0,
            },
            20.0,
        );
        for (n, point) in path.iter().enumerate() {
            let next = path[(n + 1) % path.len()];
            let gap = (next.0 - point.0).hypot(next.1 - point.1);
            assert!((gap - LINE_PITCH).abs() < 0.2, "gap {gap} after {n}");
        }
    }

    #[test]
    fn frames_fade_out_to_nothing() {
        let mut text = Text::new();
        let content = Content::Status {
            tone: Tone::You,
            pill: true,
            low: false,
            text: "Hi".into(),
        };
        let card = Card::new(&mut text, &content, SCREEN, 1);
        let mut frame = vec![9; card.still.len()];
        card.draw(&mut frame, 3.0, 0.0);
        assert!(frame.iter().all(|part| *part == 0));
    }
}
