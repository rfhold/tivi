//! `tivi lock`: covers every display until the password is right.
//! Niri keeps the session locked if this process dies, and the service starts
//! it again, so a crash never opens the session.

mod pam;

use std::error::Error;
use std::time::{Duration, Instant};

use chrono::Local;
use iced::futures::{SinkExt, Stream};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{Space, column, container, responsive, row, stack, text};
use iced::{Color, Element, Event, Fill, Subscription, Task, event, window};
use iced_sessionlock::to_session_message;

use crate::{device, dots, session, ui};

const LONGEST: usize = 512;
/// A picture of the password never shows more than this many letters.
const SHOWN: usize = 24;

#[to_session_message]
#[derive(Debug, Clone)]
enum Message {
    Shown,
    Minute,
    Glint,
    Type(String),
    Erase,
    Clear,
    Submit,
    Checked(pam::Answer),
    /// `loginctl unlock-session`, a way in when the password box fails.
    Released,
}

struct Lock {
    clock: String,
    date: String,
    battery: Option<device::Battery>,
    password: String,
    checking: bool,
    problem: Option<String>,
    caps: bool,
    ready: bool,
    started: Instant,
}

pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    // Locking without a way to check the password would be a trap.
    if !pam::available() {
        return Err("the PAM service tivi-lock is not installed, so the screen stays open".into());
    }
    iced_sessionlock::disable_clipboard();
    iced_sessionlock::application(Lock::new, Lock::update, Lock::view)
        .subscription(Lock::subscription)
        .style(|_: &Lock, _: &iced::Theme| iced::theme::Style {
            background_color: Color::BLACK,
            text_color: ui::TEXT,
        })
        .run()?;
    Ok(())
}

fn input(event: Event, _: event::Status, _: window::Id) -> Option<Message> {
    let Event::Keyboard(keyboard::Event::KeyPressed {
        key,
        modifiers,
        text,
        ..
    }) = event
    else {
        return None;
    };
    match key.as_ref() {
        Key::Named(Named::Enter) => Some(Message::Submit),
        Key::Named(Named::Backspace) if modifiers.control() => Some(Message::Clear),
        Key::Named(Named::Backspace) => Some(Message::Erase),
        Key::Named(Named::Escape) => Some(Message::Clear),
        Key::Character("u") if modifiers.control() => Some(Message::Clear),
        _ if modifiers.control() || modifiers.logo() => None,
        _ => {
            let typed: String = text?
                .chars()
                .filter(|letter| !letter.is_control())
                .collect();
            Some(Message::Type(typed))
        }
    }
}

fn minutes() -> impl Stream<Item = Message> {
    iced::stream::channel(1, async |mut output| {
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            let _ = output.send(Message::Minute).await;
        }
    })
}

fn released() -> impl Stream<Item = Message> {
    iced::stream::channel(1, async |mut output| {
        let (sender, mut signals) = tokio::sync::mpsc::unbounded_channel();
        let watch = async {
            loop {
                if let Err(error) = session::watch(&sender).await {
                    eprintln!("tivi lock: {error}");
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        };
        let answer = async {
            while let Some(signal) = signals.recv().await {
                if signal == session::Signal::Unlock {
                    let _ = output.send(Message::Released).await;
                }
            }
        };
        tokio::join!(watch, answer);
    })
}

impl Lock {
    fn new() -> Self {
        let mut lock = Self {
            clock: String::new(),
            date: String::new(),
            battery: None,
            password: String::with_capacity(LONGEST),
            checking: false,
            problem: None,
            caps: false,
            ready: false,
            started: Instant::now(),
        };
        lock.refresh();
        lock
    }

    fn refresh(&mut self) {
        let now = Local::now();
        self.clock = now.format("%-I:%M").to_string();
        self.date = now.format("%A, %-d %B").to_string();
        self.battery = device::battery();
        self.caps = device::caps_lock();
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut all = vec![
            event::listen_with(input),
            Subscription::run(minutes),
            Subscription::run(released),
        ];
        if !self.ready {
            all.push(event::listen_raw(|event, _, _| {
                matches!(event, Event::Window(window::Event::RedrawRequested(_)))
                    .then_some(Message::Shown)
            }));
        }
        if self.checking {
            all.push(iced::time::every(Duration::from_millis(40)).map(|_| Message::Glint));
        }
        Subscription::batch(all)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Shown => {
                if !std::mem::replace(&mut self.ready, true) {
                    session::ready();
                }
            }
            Message::Minute => self.refresh(),
            Message::Glint => dots::set_glint(self.started.elapsed()),
            Message::Checked(answer) => {
                self.checking = false;
                match answer {
                    pam::Answer::Right => return Task::done(Message::UnLock),
                    pam::Answer::Wrong(note) => self.problem = Some(note),
                }
            }
            Message::Released => return Task::done(Message::UnLock),
            _ if self.checking => {}
            Message::Type(typed) => {
                self.caps = device::caps_lock();
                if self.password.len() + typed.len() <= LONGEST {
                    self.password.push_str(&typed);
                    self.problem = None;
                }
            }
            Message::Erase => {
                self.password.pop();
                self.problem = None;
            }
            Message::Clear => {
                self.password.clear();
                self.problem = None;
            }
            // An empty one would only count as a wrong try.
            Message::Submit if !self.password.is_empty() => {
                self.checking = true;
                self.problem = None;
                self.started = Instant::now();
                let password =
                    std::mem::replace(&mut self.password, String::with_capacity(LONGEST));
                return Task::perform(
                    async move {
                        tokio::task::spawn_blocking(move || pam::check(password))
                            .await
                            .unwrap_or_else(|_| pam::Answer::Wrong(pam::BROKEN.into()))
                    },
                    Message::Checked,
                );
            }
            _ => {}
        }
        Task::none()
    }

    fn view(&self, _: window::Id) -> Element<'_, Message> {
        stack![responsive(|size| self.middle(size.width)), self.corner()].into()
    }

    fn middle(&self, width: f32) -> Element<'_, Message> {
        let clock = (width * 0.118).clamp(70.0, 200.0) as u32;
        let count = self.password.chars().count();
        let typed: Element<_> = if self.checking {
            ui::activity()
        } else {
            row((0..count.min(SHOWN)).map(|_| {
                container(Space::new())
                    .width(8)
                    .height(8)
                    .style(|_| {
                        container::Style::default()
                            .background(ui::FOCUS_TEXT)
                            .border(iced::Border::default().rounded(4))
                    })
                    .into()
            }))
            .spacing(6)
            .into()
        };
        let hint = if self.checking {
            text("Checking").color(ui::MUTED)
        } else if let Some(problem) = &self.problem {
            text(problem).color(ui::FAILED)
        } else if self.caps {
            text("Caps Lock is on").color(ui::TEXT)
        } else {
            text("Type your password, then press Enter").color(ui::MUTED)
        };
        container(
            column![
                ui::picture(dots::digits(&self.clock, clock)),
                text(&self.date).size(20).color(ui::MUTED),
                Space::new().height(70),
                container(typed).center_x(Fill).center_y(26),
                hint.size(16),
            ]
            .spacing(18)
            .align_x(iced::Center),
        )
        .center(Fill)
        .into()
    }

    fn corner(&self) -> Element<'_, Message> {
        let battery = self.battery.map(|battery| {
            let color = if battery.percent <= 15 && !battery.charging {
                ui::FAILED
            } else {
                ui::MUTED
            };
            let label = format!(
                "{}%{}",
                battery.percent,
                if battery.charging { ", charging" } else { "" }
            );
            text(label).size(16).color(color)
        });
        container(column![].extend(battery.map(Into::into)))
            .align_right(Fill)
            .padding([22, 28])
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(words: &[&str]) -> Lock {
        let mut lock = Lock::new();
        for word in words {
            let _ = lock.update(Message::Type((*word).into()));
        }
        lock
    }

    #[test]
    fn keys_edit_the_password() {
        let mut lock = typed(&["a", "é", "c"]);
        let _ = lock.update(Message::Erase);
        assert_eq!(lock.password, "aé");
        let _ = lock.update(Message::Clear);
        assert!(lock.password.is_empty());
        let _ = lock.update(Message::Submit);
        assert!(!lock.checking);
    }

    #[test]
    fn a_wrong_password_asks_again() {
        let mut lock = typed(&["wrong"]);
        lock.checking = true;
        let _ = lock.update(Message::Type("more".into()));
        assert_eq!(lock.password, "wrong");
        let _ = lock.update(Message::Checked(pam::Answer::Wrong("No".into())));
        assert!(!lock.checking && lock.problem.is_some());
        let _ = lock.update(Message::Type("x".into()));
        assert!(lock.problem.is_none());
    }

    #[test]
    fn long_input_is_refused_whole() {
        let mut lock = typed(&["a"]);
        let _ = lock.update(Message::Type("b".repeat(LONGEST)));
        assert_eq!(lock.password, "a");
    }
}
