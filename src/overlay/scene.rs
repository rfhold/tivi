//! What the overlay draws, in the dot look it shares with Computer Use.

use std::f32::consts::PI;

use computer_use_dots::{
    Color, Dot, EDGE, INK, Layout, Light, NOTE, Rect, Style, Text, Tone, Words, place,
};

const PILL_PITCH: f32 = 2.6;
const PILL: (f32, f32) = (76.0, 26.0);
/// Where Hex draws its own indicator, so ours takes over in place.
const PILL_MIDDLE: f32 = 52.0;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Content {
    /// The pill with a message under it: at the top, or `low` to clear a mark.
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
        label: String,
        low: bool,
    },
}

const MESSAGE: Style = Style {
    size: 18.0,
    line: 24.0,
    pad: (16.0, 8.0),
    radius: 14.0,
};
const TOAST: Style = Style {
    size: 16.0,
    line: 21.0,
    pad: (0.0, 0.0),
    radius: 0.0,
};
const FAINT: Color = Color::rgb(149, 153, 162);
const TOAST_WIDTH: f32 = 330.0;
const TOAST_EDGE: f32 = 28.0;
const LEVEL: (f32, f32) = (330.0, 42.0);

pub(super) fn layout(text: &mut Text, content: &Content, screen: (f32, f32), scale: f32) -> Layout {
    match content {
        Content::Status {
            tone,
            pill,
            low,
            text: words,
        } => status(text, *tone, *pill, *low, words, screen, scale),
        Content::Toast {
            title,
            body,
            urgent,
            top,
        } => toast(text, (title, body), *urgent, *top, screen, scale),
        Content::Level {
            percent,
            label,
            low,
        } => level(text, *percent, label, *low, screen, scale),
    }
}

fn status(
    text: &mut Text,
    tone: Tone,
    pill: bool,
    low: bool,
    words: &str,
    screen: (f32, f32),
    scale: f32,
) -> Layout {
    let mut layout = Layout::new(tone);
    let label = text.label(words, &MESSAGE, screen, scale);
    let size = label.as_ref().map_or((0.0, 0.0), |label| label.size);
    let middle = if low {
        screen.1 - EDGE - size.1 - 21.0
    } else {
        PILL_MIDDLE
    };
    if pill {
        let area = Rect {
            x: (screen.0 - PILL.0) / 2.0,
            y: middle - PILL.1 / 2.0,
            w: PILL.0,
            h: PILL.1,
        };
        layout.plates.push((area, PILL.1 / 2.0));
        pill_dots(
            &mut layout.dots,
            (screen.0 / 2.0, middle),
            tone == Tone::Failed,
        );
    }
    if let Some(label) = label {
        let at = place(size, screen.0 / 2.0, middle + 21.0, screen);
        layout.add_label(label, at);
    }
    layout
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
            (text.set(&line, style, width, scale), ink)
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
    label: &str,
    low: bool,
    screen: (f32, f32),
    scale: f32,
) -> Layout {
    // Fixed widths, so the dots stay put while the number changes.
    let columns = if label.len() > 6 { 30 } else { 46 };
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
    let filled = percent.min(100) * columns;
    let dots = (0..columns)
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
    let (buffer, size) = text.set(label, &NOTE, LEVEL.0, scale);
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
            light: Light::Moving {
                x,
                y: dy,
                power: if failed { failed_power } else { pill_power },
            },
        });
    }
}

fn bump(offset: f32, width: f32) -> f32 {
    (-(offset / width).powi(2)).exp()
}

fn failed_power(x: f32, dy: f32, age: f32) -> f32 {
    bump(dy, 1.6) * (0.55 + 0.45 * (x / 9.0 - age * 2.0).cos())
}

fn pill_power(x: f32, dy: f32, age: f32) -> f32 {
    let wave = 5.0 * (x / PILL.0 * PI * 3.2 - age * 4.0).sin();
    bump(dy - wave, 1.7).max(bump(dy + wave, 1.7) * 0.55)
}

#[cfg(test)]
mod tests {
    use super::*;
    use computer_use_dots::Card;

    const SCREEN: (f32, f32) = (1280.0, 720.0);

    fn card(text: &mut Text, content: &Content) -> Card {
        let layout = layout(text, content, SCREEN, 1.0);
        Card::new(text, layout, SCREEN, 1.0)
    }

    fn status(low: bool, words: &str) -> Content {
        Content::Status {
            tone: Tone::Agent,
            pill: true,
            low,
            text: words.into(),
        }
    }

    #[test]
    fn long_messages_wrap() {
        let mut text = Text::default();
        let short = card(&mut text, &status(false, "Done")).bounds;
        let long = card(&mut text, &status(false, &"word ".repeat(60))).bounds;
        assert!(long.h > short.h + MESSAGE.line);
        assert!(long.w <= 700.0 + 32.0 + 44.0 + 2.0);
    }

    #[test]
    fn a_low_status_leaves_the_top_free() {
        let mut text = Text::default();
        for words in ["Done".to_owned(), "word ".repeat(60)] {
            let (top, low) = (
                card(&mut text, &status(false, &words)).bounds,
                card(&mut text, &status(true, &words)).bounds,
            );
            assert!(!top.overlaps(low));
            assert!(low.y + low.h <= SCREEN.1);
        }
    }

    #[test]
    fn only_the_status_keeps_moving() {
        let mut text = Text::default();
        assert!(card(&mut text, &status(false, "Hi")).moves());
        let level = Content::Level {
            percent: 40,
            label: "40%".into(),
            low: false,
        };
        assert!(!card(&mut text, &level).moves());
        let toast = Content::Toast {
            title: "Title".into(),
            body: "Body".into(),
            urgent: true,
            top: 84.0,
        };
        assert!(!card(&mut text, &toast).moves());
    }
}
