//! Dot artwork for the Scope look: the clock, levels, focus and large icons.
//! Pictures are cached, because the renderer keys its own cache on the handle.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use iced::widget::image::Handle;

thread_local! {
    /// Pixels per logical point, 3 where nobody asked the display.
    static SCALE: Cell<f32> = const { Cell::new(3.0) };
}

/// Sets the scale of the display that the next pictures are for.
pub(crate) fn set_scale(scale: f32) {
    SCALE.set(scale.clamp(1.0, 4.0));
}

/// Home shows an icon for every app at once.
const CACHE_LIMIT: usize = 512;
const GRID: u32 = 60;
/// Dots along a side of an icon on Home.
pub(crate) const TILE: u32 = 33;
pub(crate) const YOU: [u8; 3] = [250, 245, 235];
pub(crate) const SYSTEM: [u8; 3] = [179, 199, 230];
pub(crate) const FAILED: [u8; 3] = [255, 122, 105];

/// How long the glint takes to cross an activity indicator.
const SWEEP: f32 = 1.4;
const BAND: f32 = 0.3;

/// Where the glint is, from 0 to 1. Every indicator shares it.
static GLINT: AtomicU32 = AtomicU32::new(0);

pub(crate) fn set_glint(elapsed: Duration) {
    let at = (elapsed.as_secs_f32() / SWEEP).fract();
    GLINT.store(at.to_bits(), Ordering::Relaxed);
}

/// How bright an indicator's dot is at `at`, a share of its width.
pub(crate) fn shine(at: f32) -> f32 {
    let glint = f32::from_bits(GLINT.load(Ordering::Relaxed));
    let middle = glint * (1.0 + 2.0 * BAND) - BAND;
    0.25 + 0.75 * (1.0 - (at - middle).abs() / BAND).max(0.0)
}

#[derive(Clone)]
pub(crate) struct Picture {
    pub(crate) handle: Handle,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

#[derive(Clone, Debug, PartialEq)]
enum Key {
    Field {
        reach: u32,
        height: u32,
    },
    Patch {
        width: u32,
        height: u32,
    },
    Digits {
        text: String,
        height: u32,
    },
    Meter {
        percent: u32,
    },
    Level {
        width: u32,
        height: u32,
        percent: u32,
        color: [u8; 3],
    },
    Space {
        active: bool,
        used: bool,
        urgent: bool,
    },
    Icon {
        name: String,
        size: u32,
        tint: Option<[u8; 3]>,
    },
    Tile {
        name: String,
        pitch: u32,
        tint: Option<[u8; 3]>,
    },
    Failed,
}

/// An icon sampled down to one colour per dot.
#[derive(Clone, Debug)]
pub(crate) struct Grid {
    side: u32,
    cells: Vec<[u8; 4]>,
}

impl Grid {
    /// How much of each dot shows, from 0 to 1.
    pub(crate) fn alphas(&self) -> Vec<f32> {
        let alpha = |cell: &[u8; 4]| f32::from(cell[3]) / 255.0;
        self.cells.iter().map(alpha).collect()
    }

    /// The same icon with fewer, larger dots.
    pub(crate) fn coarser(&self, side: u32) -> Self {
        let pixels = self.cells.iter().flatten().copied().collect();
        let image = image::RgbaImage::from_raw(self.side, self.side, pixels)
            .expect("a grid has a cell for each dot");
        let small =
            image::imageops::resize(&image, side, side, image::imageops::FilterType::Triangle);
        Self {
            side,
            cells: small.pixels().map(|pixel| pixel.0).collect(),
        }
    }

    pub(crate) fn from_image(image: &image::RgbaImage) -> Self {
        let (width, height) = image.dimensions();
        let longest = width.max(height).max(1);
        let mut square = image::RgbaImage::new(longest, longest);
        let left = i64::from((longest - width) / 2);
        let top = i64::from((longest - height) / 2);
        image::imageops::overlay(&mut square, image, left, top);
        let small =
            image::imageops::resize(&square, GRID, GRID, image::imageops::FilterType::Triangle);
        Self {
            side: GRID,
            cells: small.pixels().map(|pixel| pixel.0).collect(),
        }
    }

    pub(crate) fn from_svg(source: &[u8], side: u32) -> Option<Self> {
        use resvg::{tiny_skia, usvg};
        let tree = usvg::Tree::from_data(source, &usvg::Options::default()).ok()?;
        let size = tree.size();
        let scale = side as f32 / size.width().max(size.height());
        let transform = tiny_skia::Transform::from_scale(scale, scale).post_translate(
            (side as f32 - size.width() * scale) / 2.0,
            (side as f32 - size.height() * scale) / 2.0,
        );
        let mut pixmap = tiny_skia::Pixmap::new(side, side)?;
        resvg::render(&tree, transform, &mut pixmap.as_mut());
        let cells = pixmap
            .pixels()
            .iter()
            .map(|pixel| {
                let color = pixel.demultiply();
                [color.red(), color.green(), color.blue(), color.alpha()]
            })
            .collect();
        Some(Self { side, cells })
    }
}

struct Canvas {
    pixels: Vec<u8>,
    size: (u32, u32),
    points: (f32, f32),
    scale: f32,
}

impl Canvas {
    fn new(width: f32, height: f32) -> Self {
        let scale = SCALE.get();
        let size = (
            (width * scale).ceil() as u32,
            (height * scale).ceil() as u32,
        );
        Self {
            pixels: vec![0; size.0 as usize * size.1 as usize * 4],
            size,
            points: (width, height),
            scale,
        }
    }

    fn dot(&mut self, x: f32, y: f32, radius: f32, color: [u8; 3], alpha: f32) {
        let (x, y, radius) = (x * self.scale, y * self.scale, radius * self.scale);
        let span = |middle: f32, limit: u32| {
            (middle - radius - 1.0).max(0.0) as u32
                ..((middle + radius + 1.0).max(0.0).ceil() as u32).min(limit)
        };
        for row in span(y, self.size.1) {
            for column in span(x, self.size.0) {
                let distance = (column as f32 + 0.5 - x).hypot(row as f32 + 0.5 - y);
                let cover = (radius - distance + 0.5).clamp(0.0, 1.0) * alpha;
                let at = (row as usize * self.size.0 as usize + column as usize) * 4;
                let pixel = &mut self.pixels[at..at + 4];
                let shade = (cover * 255.0) as u8;
                if shade > pixel[3] {
                    pixel[..3].copy_from_slice(&color);
                    pixel[3] = shade;
                }
            }
        }
    }

    fn finish(self) -> Picture {
        Picture {
            handle: Handle::from_rgba(self.size.0, self.size.1, self.pixels),
            width: self.points.0,
            height: self.points.1,
        }
    }
}

thread_local! {
    static CACHE: RefCell<VecDeque<(Key, f32, Picture)>> = const { RefCell::new(VecDeque::new()) };
}

fn cached(key: Key, draw: impl FnOnce() -> Canvas) -> Picture {
    let scale = SCALE.get();
    CACHE.with_borrow_mut(|cache| {
        let known = |(known, at, _): &(Key, f32, Picture)| *known == key && *at == scale;
        let entry = match cache.iter().position(known) {
            Some(index) => cache.remove(index).expect("cached picture index"),
            None => {
                if cache.len() == CACHE_LIMIT {
                    cache.pop_front();
                }
                (key, scale, draw().finish())
            }
        };
        let picture = entry.2.clone();
        cache.push_back(entry);
        picture
    })
}

/// Lit dots that fade out to the right, behind a focused row.
pub(crate) fn field(reach: u32, height: u32) -> Picture {
    cached(Key::Field { reach, height }, || {
        lit(reach, height, |along| 0.62 * (1.0 - along))
    })
}

/// Evenly lit dots behind a small focused control.
pub(crate) fn patch(width: u32, height: u32) -> Picture {
    cached(Key::Patch { width, height }, || {
        lit(width, height, |_| 0.55)
    })
}

fn lit(width: u32, height: u32, power: impl Fn(f32) -> f32) -> Canvas {
    let mut canvas = Canvas::new(width as f32, height as f32);
    for column in 0..width / 6 {
        let x = column as f32 * 6.0 + 3.0 + (width % 6) as f32 / 2.0;
        for row in 0..height / 6 {
            let y = row as f32 * 6.0 + 3.0 + (height % 6) as f32 / 2.0;
            canvas.dot(x, y, 1.05, YOU, power(x / width as f32));
        }
    }
    canvas
}

fn glyph(letter: char) -> [u8; 7] {
    match letter {
        '0' => [14, 17, 19, 21, 25, 17, 14],
        '1' => [4, 12, 4, 4, 4, 4, 14],
        '2' => [14, 17, 1, 2, 4, 8, 31],
        '3' => [31, 2, 4, 2, 1, 17, 14],
        '4' => [2, 6, 10, 18, 31, 2, 2],
        '5' => [31, 16, 30, 1, 1, 17, 14],
        '6' => [6, 8, 16, 30, 17, 17, 14],
        '7' => [31, 1, 2, 4, 8, 8, 8],
        '8' => [14, 17, 17, 14, 17, 17, 14],
        '9' => [14, 17, 17, 15, 1, 2, 12],
        _ => [0; 7],
    }
}

/// Digits and colons on a 5 by 7 dot grid.
pub(crate) fn digits(text: &str, height: u32) -> Picture {
    let key = Key::Digits {
        text: text.to_owned(),
        height,
    };
    cached(key, || {
        let pitch = height as f32 / 7.0;
        let columns: usize = text
            .chars()
            .map(|letter| if letter == ':' { 2 } else { 6 })
            .sum();
        let mut canvas = Canvas::new(columns.max(1) as f32 * pitch, height as f32);
        let mut left = 0.5;
        for letter in text.chars() {
            if letter == ':' {
                for row in [2.0, 4.0] {
                    canvas.dot(left * pitch, (row + 0.5) * pitch, pitch * 0.38, YOU, 0.95);
                }
                left += 2.0;
                continue;
            }
            for (row, bits) in glyph(letter).into_iter().enumerate() {
                for column in 0..5 {
                    let on = bits >> (4 - column) & 1 == 1;
                    let (radius, alpha) = if on { (0.38, 0.95) } else { (0.14, 0.2) };
                    canvas.dot(
                        (left + column as f32) * pitch,
                        (row as f32 + 0.5) * pitch,
                        pitch * radius,
                        YOU,
                        alpha,
                    );
                }
            }
            left += 6.0;
        }
        canvas
    })
}

/// One line of dots filled to `percent`.
pub(crate) fn meter(percent: u32) -> Picture {
    let percent = percent.min(100);
    cached(Key::Meter { percent }, || {
        let mut canvas = Canvas::new(200.0, 12.0);
        for step in 0..40 {
            let on = step * 100 < percent * 40;
            let (radius, alpha) = if on { (1.8, 0.95) } else { (1.1, 0.35) };
            canvas.dot(step as f32 * 5.0 + 2.5, 6.0, radius, YOU, alpha);
        }
        canvas
    })
}

/// Rows of dots filled to `percent`, for the bar and its panels.
pub(crate) fn level(width: u32, height: u32, percent: u32, color: [u8; 3]) -> Picture {
    let percent = percent.min(100);
    let key = Key::Level {
        width,
        height,
        percent,
        color,
    };
    cached(key, || {
        let pitch = if height > 11 { 5 } else { 4 };
        let mut canvas = Canvas::new(width as f32, height as f32);
        let columns = width / pitch;
        let at = |step: u32| (step as f32 + 0.5) * pitch as f32;
        for column in 0..columns {
            let on = column * 100 < percent * columns;
            let alpha = if on { 0.9 } else { 0.16 };
            for row in 0..height / pitch {
                canvas.dot(at(column), at(row), pitch as f32 * 0.34, color, alpha);
            }
        }
        canvas
    })
}

/// A workspace: longer when it is in view, dimmer when it is empty.
pub(crate) fn space(active: bool, used: bool, urgent: bool) -> Picture {
    let key = Key::Space {
        active,
        used,
        urgent,
    };
    cached(key, || {
        let columns = if active { 7 } else { 2 };
        let mut canvas = Canvas::new(columns as f32 * 4.0, 8.0);
        let (color, alpha) = match (urgent, active, used) {
            (true, ..) => (FAILED, 0.95),
            (_, true, _) => (YOU, 0.95),
            (_, _, true) => (YOU, 0.5),
            _ => (YOU, 0.2),
        };
        let at = |step: i32| step as f32 * 4.0 + 2.0;
        for column in 0..columns {
            for row in 0..2 {
                canvas.dot(at(column), at(row), 1.4, color, alpha);
            }
        }
        canvas
    })
}

/// An app's icon among others, in dots large enough to see at this size.
pub(crate) fn tile(name: &str, grid: &Grid, pitch: u32, tint: Option<[u8; 3]>) -> Picture {
    let key = Key::Tile {
        name: name.to_owned(),
        pitch,
        tint,
    };
    cached(key, || draw_icon(&grid.coarser(TILE), TILE * pitch, tint))
}

/// `tint` replaces the icon's own colours.
pub(crate) fn icon(name: &str, grid: &Grid, size: u32, tint: Option<[u8; 3]>) -> Picture {
    let key = Key::Icon {
        name: name.to_owned(),
        size,
        tint,
    };
    cached(key, || draw_icon(grid, size, tint))
}

fn draw_icon(grid: &Grid, size: u32, tint: Option<[u8; 3]>) -> Canvas {
    let mut canvas = Canvas::new(size as f32, size as f32);
    let pitch = size as f32 / grid.side as f32;
    for (at, &[r, g, b, alpha]) in grid.cells.iter().enumerate() {
        let alpha = alpha as f32 / 255.0;
        if alpha > 0.1 {
            let (column, row) = (at as u32 % grid.side, at as u32 / grid.side);
            canvas.dot(
                (column as f32 + 0.5) * pitch,
                (row as f32 + 0.5) * pitch,
                pitch * 0.38 * alpha.sqrt(),
                tint.unwrap_or([r, g, b]),
                0.92 * alpha,
            );
        }
    }
    canvas
}

/// The overlay's wave gone flat, for a problem.
pub(crate) fn failed() -> Picture {
    cached(Key::Failed, || {
        let mut canvas = Canvas::new(76.0, 22.0);
        for (column, row) in (0..26).flat_map(|column| (0..7).map(move |row| (column, row))) {
            let (radius, color, alpha) = match row {
                3 => (1.1, FAILED, 0.95),
                _ => (0.65, SYSTEM, 0.12),
            };
            let (x, y) = (column as f32 * 2.6 + 5.5, row as f32 * 2.6 + 3.2);
            canvas.dot(x, y, radius, color, alpha);
        }
        canvas
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_glint_crosses_and_starts_over() {
        let brightest = |seconds: f32| {
            set_glint(Duration::from_secs_f32(seconds));
            (0..=10)
                .max_by(|a, b| shine(*a as f32 / 10.0).total_cmp(&shine(*b as f32 / 10.0)))
                .unwrap()
        };
        assert_eq!(brightest(SWEEP * 0.5), 5);
        assert!(brightest(SWEEP * 0.7) > 5);
        assert!(brightest(SWEEP * 1.3) < 5);
    }

    #[test]
    fn pictures_are_reused_until_they_change() {
        assert_eq!(digits("9:41", 46).handle, digits("9:41", 46).handle);
        assert_ne!(digits("9:41", 46).handle, digits("9:42", 46).handle);
        assert_eq!(meter(100).handle, meter(250).handle);
    }

    #[test]
    fn every_digit_has_its_own_shape() {
        let mut shapes: Vec<_> = ('0'..='9').map(glyph).collect();
        assert!(shapes.iter().all(|shape| *shape != [0; 7]));
        shapes.sort_unstable();
        shapes.dedup();
        assert_eq!(shapes.len(), 10);
    }

    #[test]
    fn icons_keep_their_shape_in_a_square_grid() {
        let wide = image::RgbaImage::from_pixel(80, 40, image::Rgba([255, 0, 0, 255]));
        let grid = Grid::from_image(&wide);
        let at = |x: u32, y: u32| grid.cells[(y * grid.side + x) as usize];
        assert_eq!(at(30, 30), [255, 0, 0, 255]);
        assert_eq!(at(30, 2)[3], 0);
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="#00ff00"/></svg>"##;
        let grid = Grid::from_svg(svg, 20).unwrap();
        assert_eq!(grid.cells[210], [0, 255, 0, 255]);
    }
}
