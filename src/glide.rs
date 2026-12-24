//! A list that scrolls smoothly. It keeps its own position, so frames of a
//! scroll cost no messages and no rebuilt views.

use std::ops::Range;
use std::time::Instant;

use iced::advanced::layout::{self, Layout};
use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Renderer as _, Shell, Widget, overlay, renderer};
use iced::keyboard::{self, Key, key::Named};
use iced::{
    Border, Element, Event, Length, Point, Rectangle, Renderer, Size, Theme, Vector, mouse, window,
};

use crate::ui;

/// How far one click of a wheel goes.
const CLICK: f32 = 96.0;
/// How much of the neighbouring rows shows beside the one brought into view.
const PEEK: f32 = 24.0;
/// Seconds to cover most of the way to where a click or a key leads.
const EASE: f32 = 0.055;
/// Seconds for most of the speed to go once fingers leave the touchpad.
const COAST: f32 = 0.3;
const SLOWEST: f32 = 60.0;
const FASTEST: f32 = 5000.0;
const THUMB: f32 = 3.0;
const THUMB_REACH: f32 = 12.0;

/// Shows up to `height` of `content`. When `reveal`, a span within the content,
/// changes, it glides into view. A new `key` is a new list, which starts there.
pub(crate) fn glide<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    reveal: Range<f32>,
    height: f32,
    key: u64,
) -> Element<'a, M> {
    Element::new(Glide {
        content: content.into(),
        reveal,
        height,
        key,
    })
}

struct Glide<'a, M> {
    content: Element<'a, M>,
    reveal: Range<f32>,
    height: f32,
    key: u64,
}

#[derive(Default)]
struct State {
    motion: Motion,
    shown: Option<(u64, Range<f32>)>,
    /// A key was pressed, so the span comes back into view even if unchanged.
    recall: bool,
    /// Where on the thumb it is held.
    held: Option<f32>,
}

#[derive(Debug, Default)]
struct Motion {
    at: f32,
    to: f32,
    /// Touchpad movement since the last frame.
    moved: f32,
    /// Distance covered by guessing since the touchpad last spoke.
    guessed: f32,
    speed: f32,
    last: Option<Instant>,
}

impl Motion {
    fn click(&mut self, lines: f32) {
        self.speed = 0.0;
        self.to += lines * CLICK;
    }

    fn jump(&mut self, at: f32) {
        *self = Self {
            at,
            to: at,
            ..Self::default()
        };
    }

    /// Moves as little as brings `span` into view.
    fn reveal(&mut self, span: &Range<f32>, room: f32) {
        self.speed = 0.0;
        self.to = self
            .to
            .max(span.end + PEEK - room)
            .min((span.start - PEEK).max(0.0));
    }

    /// Advances one frame. True while there is more to come.
    fn step(&mut self, now: Instant, end: f32) -> bool {
        let passed = self
            .last
            .map_or(1.0 / 60.0, |last| (now - last).as_secs_f32())
            .clamp(0.001, 0.05);
        if self.moved != 0.0 {
            // What was guessed since the last report is part of this one.
            let ahead = if self.moved * self.guessed > 0.0 {
                self.guessed.abs().min(self.moved.abs()) * self.moved.signum()
            } else {
                0.0
            };
            self.at += self.moved - ahead;
            let speed = (self.moved / passed).clamp(-FASTEST, FASTEST);
            self.speed = f32::midpoint(self.speed, speed);
            self.moved = 0.0;
            self.guessed = 0.0;
            self.to = self.at;
        } else if self.speed.abs() > SLOWEST {
            let far = self.speed * passed;
            self.at += far;
            self.guessed += far;
            self.speed *= (-passed / COAST).exp();
            self.to = self.at;
        } else {
            self.speed = 0.0;
            self.guessed = 0.0;
        }
        self.to = self.to.clamp(0.0, end);
        if !(0.0..=end).contains(&self.at) {
            self.at = self.at.clamp(0.0, end);
            self.speed = 0.0;
        }
        self.at += (self.to - self.at) * (1.0 - (-passed / EASE).exp());
        if (self.to - self.at).abs() < 0.4 {
            self.at = self.to;
        }
        let moving = self.at != self.to || self.speed != 0.0;
        self.last = moving.then_some(now);
        moving
    }
}

/// Where the thumb is, if there is anything to scroll.
fn thumb(bounds: Rectangle, content: f32, at: f32) -> Option<Rectangle> {
    let end = content - bounds.height;
    (end > 0.5).then(|| {
        let height = (bounds.height * bounds.height / content).max(THUMB_REACH * 2.0);
        Rectangle {
            x: bounds.x + bounds.width - THUMB,
            y: bounds.y + (at / end).clamp(0.0, 1.0) * (bounds.height - height),
            width: THUMB,
            height,
        }
    })
}

/// The cursor as the content sees it. Rows scrolled out of view cannot be hit.
fn within(cursor: mouse::Cursor, bounds: Rectangle, at: f32) -> mouse::Cursor {
    cursor
        .position_over(bounds)
        .map_or(mouse::Cursor::Unavailable, |point| {
            mouse::Cursor::Available(Point::new(point.x, point.y + at))
        })
}

fn seen(bounds: Rectangle, at: f32) -> Rectangle {
    bounds + Vector::new(0.0, at)
}

impl<M> Widget<M, Theme, Renderer> for Glide<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(&[&self.content]);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let most = limits.max();
        let content = self.content.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::new(Size::ZERO, Size::new(most.width, f32::INFINITY)),
        );
        let height = content.size().height.min(self.height).min(most.height);
        layout::Node::with_children(Size::new(most.width, height), vec![content])
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let bounds = layout.bounds();
        let Some(content) = layout.children().next() else {
            return;
        };
        let height = content.bounds().height;
        let end = (height - bounds.height).max(0.0);
        let bar = thumb(bounds, height, state.motion.at);

        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let over = Rectangle {
                    x: bounds.x + bounds.width - THUMB_REACH,
                    width: THUMB_REACH,
                    ..bounds
                };
                if let (Some(bar), Some(point)) = (bar, cursor.position_over(over)) {
                    let on_it = (bar.y..bar.y + bar.height).contains(&point.y);
                    state.held = Some(if on_it {
                        point.y - bar.y
                    } else {
                        bar.height / 2.0
                    });
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                if state.held.take().is_some() =>
            {
                shell.capture_event();
                return;
            }
            Event::Keyboard(keyboard::Event::KeyPressed {
                key:
                    Key::Named(
                        Named::ArrowUp
                        | Named::ArrowDown
                        | Named::PageUp
                        | Named::PageDown
                        | Named::Home
                        | Named::End
                        | Named::Tab,
                    ),
                ..
            }) => {
                state.recall = true;
                shell.request_redraw();
            }
            _ => {}
        }
        if let (Some(held), Some(bar)) = (state.held, bar)
            && let (Event::Mouse(_), Some(point)) = (event, cursor.position())
        {
            let along = (point.y - held - bounds.y) / (bounds.height - bar.height).max(1.0);
            state.motion.jump(along.clamp(0.0, 1.0) * end);
            shell.capture_event();
            shell.request_redraw();
            return;
        }

        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let shown = (self.key, self.reveal.clone());
            if state.shown.as_ref() != Some(&shown) || state.recall {
                state.recall = false;
                let new = state.shown.as_ref().is_none_or(|(key, _)| *key != self.key);
                if new {
                    state.motion.jump(0.0);
                }
                state.motion.reveal(&self.reveal, bounds.height);
                if new {
                    let to = state.motion.to.clamp(0.0, end);
                    state.motion.jump(to);
                }
                state.shown = Some(shown);
            }
            if state.motion.step(*now, end) {
                shell.request_redraw();
            }
        }

        let at = state.motion.at;
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            content,
            within(cursor, bounds, at),
            renderer,
            clipboard,
            shell,
            &seen(bounds, at),
        );

        // From anywhere on the page, unless something else wanted it. A list
        // that fits leaves the wheel to the page.
        if let Event::Mouse(mouse::Event::WheelScrolled { delta }) = event
            && end > 0.0
            && !shell.is_event_captured()
        {
            match *delta {
                mouse::ScrollDelta::Lines { y, .. } => state.motion.click(-y),
                mouse::ScrollDelta::Pixels { y, .. } => state.motion.moved -= y,
            }
            shell.capture_event();
            shell.request_redraw();
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let (Some(content), Some(clip)) = (layout.children().next(), bounds.intersection(viewport))
        else {
            return;
        };
        let at = state.motion.at;
        renderer.with_layer(clip, |renderer| {
            renderer.with_translation(Vector::new(0.0, -at), |renderer| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    content,
                    within(cursor, bounds, at),
                    &seen(clip, at),
                );
            });
        });
        if let Some(bar) = thumb(bounds, content.bounds().height, at) {
            renderer.with_layer(clip, |renderer| {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: bar,
                        border: Border::default().rounded(THUMB / 2.0),
                        ..renderer::Quad::default()
                    },
                    ui::INACTIVE.scale_alpha(if state.held.is_some() { 1.0 } else { 0.5 }),
                );
            });
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        let bounds = layout.bounds();
        let at = state.motion.at;
        layout
            .children()
            .next()
            .filter(|_| state.held.is_none())
            .map_or(mouse::Interaction::default(), |content| {
                self.content.as_widget().mouse_interaction(
                    &tree.children[0],
                    content,
                    within(cursor, bounds, at),
                    &seen(bounds, at),
                    renderer,
                )
            })
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        if let Some(content) = layout.children().next() {
            self.content.as_widget_mut().operate(
                &mut tree.children[0],
                content,
                renderer,
                operation,
            );
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, Theme, Renderer>> {
        let at = tree.state.downcast_ref::<State>().motion.at;
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout.children().next()?,
            renderer,
            viewport,
            translation - Vector::new(0.0, at),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    /// Runs until it stops, returning every position on the way.
    fn run(motion: &mut Motion, end: f32) -> Vec<f32> {
        let mut now = motion.last.unwrap_or_else(Instant::now);
        let mut path = Vec::new();
        loop {
            now += FRAME;
            let more = motion.step(now, end);
            path.push(motion.at);
            assert!(path.len() < 400, "never stops");
            if !more {
                return path;
            }
        }
    }

    #[test]
    fn a_click_eases_all_the_way_without_going_back() {
        let mut motion = Motion::default();
        motion.click(1.0);
        let path = run(&mut motion, 1000.0);
        assert!(path.len() > 8, "{path:?}");
        assert!(path.is_sorted());
        assert_eq!(path.last(), Some(&CLICK));
        motion.click(100.0);
        assert_eq!(run(&mut motion, 1000.0).last(), Some(&1000.0));
        motion.click(-100.0);
        assert_eq!(run(&mut motion, 1000.0).last(), Some(&0.0));
    }

    #[test]
    fn a_touchpad_is_followed_exactly_and_coasts_after_a_flick() {
        let mut now = Instant::now();
        let mut motion = Motion::default();
        for moved in 1..=10 {
            motion.moved = 0.5;
            now += FRAME;
            motion.step(now, 1000.0);
            assert!((motion.at - moved as f32 * 0.5).abs() < 0.01);
        }
        let mut slow = motion;
        assert!((run(&mut slow, 1000.0).last().unwrap() - 5.0).abs() < 0.01);

        let mut flick = Motion::default();
        // Reports that skip frames must not add up to more than was moved.
        for frame in 0..20 {
            flick.moved = if frame % 2 == 0 { 40.0 } else { 0.0 };
            now += FRAME;
            flick.step(now, 100_000.0);
        }
        assert!(flick.at < 440.0, "{}", flick.at);
        let from = flick.at;
        let path = run(&mut flick, 100_000.0);
        assert!(path.is_sorted() && *path.last().unwrap() > from + 100.0);
    }

    #[test]
    fn revealing_moves_only_as_far_as_needed() {
        let mut motion = Motion::default();
        motion.reveal(&(50.0..90.0), 300.0);
        assert_eq!(motion.to, 0.0);
        motion.reveal(&(400.0..440.0), 300.0);
        assert_eq!(motion.to, 440.0 + PEEK - 300.0);
        motion.reveal(&(200.0..240.0), 300.0);
        assert_eq!(motion.to, 440.0 + PEEK - 300.0);
        motion.reveal(&(0.0..40.0), 300.0);
        assert_eq!(motion.to, 0.0);
    }
}
