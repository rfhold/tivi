//! `tivi bar`: the bar on each display and the panels that drop from it.

use std::collections::{BTreeSet, HashMap};
use std::error::Error;
use std::ops::Range;
use std::time::Duration;

use chrono::Local;
use iced::futures::{SinkExt, Stream};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{
    Space, button, column, container, mouse_area, opaque, row, slider, stack, text,
};
use iced::{
    Alignment, Border, Color, Element, Event, Fill, Subscription, Task, event, mouse, window,
};
use iced_layershell::reexport::{
    Anchor, KeyboardInteractivity, Layer, NewLayerShellSettings, OutputOption,
};
use iced_layershell::settings::{LayerShellSettings, Settings, StartMode};
use iced_layershell::to_layer_message;
use tokio::sync::mpsc;
use zbus::fdo::RequestNameFlags;

use crate::status::{self, Battery, Bluetooth, Desk, Media, Network, Notices, Sound, Update};
use crate::tray::{self, Choice};
use crate::{apps, device, dots, ui};

const NAME: &str = "io.github.rfhold.Tivi.Bar";
const PATH: &str = "/io/github/rfhold/Tivi/Bar";
const HEIGHT: u32 = 36;
const CONTROLS_WIDTH: u32 = 384;
const NOTICES_WIDTH: u32 = 400;
const MENU_WIDTH: u32 = 300;
const TILE: u32 = 54;
const NOTICE: u32 = 62;
const CHOICE: u32 = 38;
const NOTICES_SHOWN: usize = 7;
const CHOICES_SHOWN: usize = 14;
const STEP: u32 = 5;
const SCROLL_ROW: f32 = 40.0;
/// A new display needs a moment before anything can be placed on it.
const DISPLAY_SETTLE: Duration = Duration::from_millis(500);
const NIGHT_UNIT: &str = "tivi-night-light";

macro_rules! icon {
    ($name:literal) => {
        include_bytes!(concat!("icons/", $name, ".svg"))
    };
}

#[derive(Debug, Clone, PartialEq)]
enum Panel {
    Controls,
    Notices,
    Menu {
        title: String,
        target: tray::Target,
        choices: Vec<Choice>,
        /// Submenus opened so far.
        path: Vec<usize>,
    },
}

impl Panel {
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Menu { target: a, .. }, Self::Menu { target: b, .. }) => a == b,
            _ => self == other,
        }
    }
}

/// What the keyboard can reach in a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Wifi,
    Bluetooth,
    Quiet,
    Night,
    Microphone,
    Profile,
    Volume,
    Brightness,
    Previous,
    Play,
    Next,
    Tray(usize),
    Settings,
    Power,
    ClearAll,
    Notice(u32),
    Back,
    Choice(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Up,
    Down,
    Left,
    Right,
    Forward,
    Backward,
    First,
    Last,
}

#[to_layer_message(multi)]
#[derive(Debug, Clone)]
enum Message {
    Minute,
    Status(Update),
    Tray(Vec<tray::Icon>),
    PlaceBars,
    Asked(String),
    Toggle(Panel, Option<window::Id>),
    Close,
    Escape,
    Step(Step),
    Act(Item),
    More(Item),
    ActFocused,
    MoreFocused,
    Remove,
    Dismissed(u32),
    Level(Item, u32),
    LevelSet(Item, Result<(), String>),
    Wheel(f32),
    Done(Result<(), String>),
    Night(Option<bool>),
    TrayClick(usize, Option<window::Id>),
    TrayMenu(usize, Option<window::Id>),
    TrayAnswer(
        tray::Icon,
        Option<window::Id>,
        Result<Option<Vec<Choice>>, String>,
    ),
    Workspace(u64),
    NextWorkspace(bool),
}

/// A level being changed. Only one change runs at a time, and the last wins.
#[derive(Debug, Default)]
struct Sending {
    sent: Option<u32>,
    wanted: u32,
}

#[derive(Default)]
struct Bar {
    clock: String,
    desk: Desk,
    battery: Option<Battery>,
    network: Network,
    bluetooth: Option<Bluetooth>,
    sound: Sound,
    profile: Option<String>,
    media: Option<Media>,
    notices: Notices,
    tray: Vec<tray::Icon>,
    backlight: Option<device::Backlight>,
    /// `None` when nothing installed can do it.
    night: Option<bool>,
    bars: HashMap<window::Id, String>,
    open: Option<(window::Id, Panel)>,
    focus: Option<Item>,
    first: usize,
    scrolled: f32,
    volume: Sending,
    brightness: Sending,
    error: Option<String>,
}

pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    iced_layershell::daemon(
        || Bar {
            clock: clock(),
            ..Bar::default()
        },
        || "tivi-bar".to_owned(),
        Bar::update,
        Bar::view,
    )
    .subscription(|_: &Bar| {
        Subscription::batch([
            status::subscription().map(Message::Status),
            tray::subscription().map(Message::Tray),
            Subscription::run(minutes),
            Subscription::run(requests),
            event::listen_with(input),
        ])
    })
    .style(|_: &Bar, _: &iced::Theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: ui::TEXT,
    })
    .settings(Settings {
        layer_settings: LayerShellSettings {
            start_mode: StartMode::Background,
            ..Default::default()
        },
        ..Default::default()
    })
    .run()?;
    Ok(())
}

/// Asks the running bar to show or hide a panel, or to close whichever is open.
pub(crate) async fn ask(panel: &str) -> zbus::Result<()> {
    zbus::Connection::session()
        .await?
        .call_method(Some(NAME), PATH, Some(NAME), "Toggle", &(panel,))
        .await
        .map(drop)
}

pub(crate) fn show(panel: &str) -> Result<(), Box<dyn Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(ask(panel))
        .map_err(|error| format!("the bar did not answer: {error}").into())
}

struct Remote(mpsc::UnboundedSender<String>);

#[zbus::interface(name = "io.github.rfhold.Tivi.Bar")]
impl Remote {
    /// `controls` or `notifications`; an empty name closes any panel.
    fn toggle(&self, panel: String) -> zbus::fdo::Result<()> {
        if !["", "controls", "notifications"].contains(&panel.as_str()) {
            return Err(zbus::fdo::Error::InvalidArgs("No such panel".into()));
        }
        let _ = self.0.send(panel);
        Ok(())
    }
}

fn requests() -> impl Stream<Item = Message> {
    iced::stream::channel(1, async |mut output| {
        let (sender, mut asked) = mpsc::unbounded_channel();
        let connection = async {
            let connection = zbus::connection::Builder::session()
                .serve_at(PATH, Remote(sender))
                .build()
                .await?;
            connection
                .request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE)
                .await?;
            Ok::<_, zbus::Error>(connection)
        };
        let _connection = match connection.await {
            Ok(connection) => connection,
            Err(error) => {
                eprintln!("tivi bar: {error}");
                std::process::exit(1);
            }
        };
        while let Some(panel) = asked.recv().await {
            let _ = output.send(Message::Asked(panel)).await;
        }
    })
}

fn clock() -> String {
    Local::now().format("%-I:%M").to_string()
}

/// Checks often enough to be right soon after the laptop wakes.
fn minutes() -> impl Stream<Item = Message> {
    iced::stream::channel(1, async |mut output| {
        let mut shown = clock();
        loop {
            let past = u64::from(chrono::Timelike::second(&Local::now()));
            let wait = Duration::from_secs((60 - past.min(59)).min(5));
            tokio::time::sleep(wait).await;
            let now = clock();
            if now != shown {
                shown = now;
                let _ = output.send(Message::Minute).await;
            }
        }
    })
}

fn input(event: Event, status: event::Status, _: window::Id) -> Option<Message> {
    match event {
        Event::Mouse(mouse::Event::WheelScrolled { delta }) if status == event::Status::Ignored => {
            Some(Message::Wheel(rows(delta)))
        }
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Back)) => Some(Message::Escape),
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modifiers,
            repeat,
            ..
        }) => Some(match key.as_ref() {
            Key::Named(Named::Escape) => Message::Escape,
            Key::Named(Named::ArrowUp) => Message::Step(Step::Up),
            Key::Named(Named::ArrowDown) => Message::Step(Step::Down),
            Key::Named(Named::ArrowLeft) => Message::Step(Step::Left),
            Key::Named(Named::ArrowRight) => Message::Step(Step::Right),
            Key::Named(Named::Tab) if modifiers.shift() => Message::Step(Step::Backward),
            Key::Named(Named::Tab) => Message::Step(Step::Forward),
            Key::Named(Named::Home) => Message::Step(Step::First),
            Key::Named(Named::End) => Message::Step(Step::Last),
            Key::Named(Named::Enter) if modifiers.shift() && !repeat => Message::MoreFocused,
            Key::Named(Named::ContextMenu) if !repeat => Message::MoreFocused,
            Key::Named(Named::Enter | Named::Space) if !repeat => Message::ActFocused,
            Key::Named(Named::Delete | Named::Backspace) => Message::Remove,
            _ => return None,
        }),
        _ => None,
    }
}

fn rows(delta: mouse::ScrollDelta) -> f32 {
    match delta {
        mouse::ScrollDelta::Lines { y, .. } => -y,
        mouse::ScrollDelta::Pixels { y, .. } => -y / SCROLL_ROW,
    }
}

impl Bar {
    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Minute => self.clock = clock(),
            Message::Status(update) => return self.learn(update),
            Message::Tray(icons) => self.tray = icons,
            Message::PlaceBars => return self.place_bars(),
            Message::Asked(name) => {
                let panel = match name.as_str() {
                    "controls" => Panel::Controls,
                    "notifications" => Panel::Notices,
                    _ => return self.close(),
                };
                return self.toggle(panel, None);
            }
            Message::Toggle(panel, bar) => return self.toggle(panel, bar),
            Message::Close => return self.close(),
            Message::Escape => {
                if let Some((_, Panel::Menu { path, .. })) = &mut self.open
                    && path.pop().is_some()
                {
                    self.enter();
                } else {
                    return self.close();
                }
            }
            Message::Step(step) => return self.step(step),
            Message::ActFocused => {
                if let Some(item) = self.focused() {
                    return self.act(item);
                }
            }
            Message::MoreFocused => {
                if let Some(item) = self.focused() {
                    return self.more(item);
                }
            }
            Message::Act(item) => {
                self.focus = Some(item);
                return self.act(item);
            }
            Message::More(item) => {
                self.focus = Some(item);
                return self.more(item);
            }
            Message::Remove => {
                if let Some(Item::Notice(id)) = self.focused() {
                    return self.dismiss(id);
                }
            }
            Message::Dismissed(id) => return self.dismiss(id),
            Message::Level(item, percent) => return self.set_level(item, percent),
            Message::LevelSet(item, result) => return self.level_set(item, result),
            Message::Wheel(rows) => {
                self.scrolled += rows;
                let whole = self.scrolled.trunc();
                self.scrolled -= whole;
                if matches!(self.open, Some((_, Panel::Notices | Panel::Menu { .. }))) {
                    let step = if whole < 0.0 { Step::Up } else { Step::Down };
                    for _ in 0..whole.abs() as usize {
                        let _ = self.step(step);
                    }
                }
            }
            Message::Done(Ok(())) => {}
            Message::Done(Err(error)) => self.fail(&error),
            Message::Night(on) => self.night = on,
            Message::TrayClick(index, bar) => {
                if let Some(icon) = self.tray.get(index).cloned() {
                    let target = icon.target.clone();
                    return Task::perform(tray::activate(target), move |answer| {
                        Message::TrayAnswer(icon.clone(), bar, answer)
                    });
                }
            }
            Message::TrayMenu(index, bar) => {
                if let Some(icon) = self.tray.get(index).cloned() {
                    let target = icon.target.clone();
                    return Task::perform(tray::menu(target), move |answer| {
                        Message::TrayAnswer(icon.clone(), bar, answer.map(Some))
                    });
                }
            }
            Message::TrayAnswer(icon, bar, answer) => match answer {
                Ok(Some(choices)) if !choices.is_empty() => {
                    let menu = Panel::Menu {
                        title: icon.title,
                        target: icon.target,
                        choices,
                        path: Vec::new(),
                    };
                    return self.toggle(menu, bar);
                }
                // The app has shown its own window.
                Ok(_) => return self.close(),
                Err(error) => self.fail(&error),
            },
            Message::Workspace(id) => {
                let request = serde_json::json!({
                    "Action": { "FocusWorkspace": { "reference": { "Id": id } } }
                });
                return Task::perform(
                    async move { apps::ask(&request.to_string()).await },
                    Message::Done,
                );
            }
            Message::NextWorkspace(down) => {
                let request = if down {
                    r#"{"Action":{"FocusWorkspaceDown":{}}}"#
                } else {
                    r#"{"Action":{"FocusWorkspaceUp":{}}}"#
                };
                return Task::perform(apps::ask(request), Message::Done);
            }
            _ => {}
        }
        Task::none()
    }

    fn learn(&mut self, update: Update) -> Task<Message> {
        match update {
            Update::Desk(desk) => {
                self.desk = desk;
                let known: BTreeSet<_> = self.bars.values().cloned().collect();
                if known != self.desk.outputs() {
                    return Task::perform(tokio::time::sleep(DISPLAY_SETTLE), |()| {
                        Message::PlaceBars
                    });
                }
            }
            Update::Battery(battery) => self.battery = battery,
            Update::Network(network) => self.network = network,
            Update::Bluetooth(bluetooth) => self.bluetooth = bluetooth,
            Update::Sound(mut sound) => {
                if self.volume.sent.is_some() {
                    sound.percent = self.sound.percent;
                }
                self.sound = sound;
            }
            Update::Profile(profile) => self.profile = profile,
            Update::Media(media) => self.media = media,
            Update::Notices(notices) => {
                self.notices = notices;
                self.scroll();
            }
        }
        Task::none()
    }

    /// One bar for each display there is.
    fn place_bars(&mut self) -> Task<Message> {
        let mut outputs = self.desk.outputs();
        let mut tasks = Vec::new();
        self.bars.retain(|id, output| {
            let stays = outputs.remove(output);
            if !stays {
                tasks.push(Task::done(Message::RemoveWindow(*id)));
            }
            stays
        });
        for output in outputs {
            let (id, task) = Message::layershell_open(NewLayerShellSettings {
                size: Some((0, HEIGHT)),
                layer: Layer::Top,
                anchor: Anchor::Top | Anchor::Left | Anchor::Right,
                exclusive_zone: Some(HEIGHT as i32),
                margin: None,
                keyboard_interactivity: KeyboardInteractivity::None,
                output_option: OutputOption::OutputName(output.clone()),
                events_transparent: false,
                namespace: Some("tivi-bar".into()),
            });
            self.bars.insert(id, output);
            tasks.push(task);
        }
        Task::batch(tasks)
    }

    fn toggle(&mut self, panel: Panel, bar: Option<window::Id>) -> Task<Message> {
        if self
            .open
            .as_ref()
            .is_some_and(|(_, open)| open.same(&panel))
        {
            return self.close();
        }
        self.error = None;
        self.scrolled = 0.0;
        let mut tasks = Vec::new();
        if panel == Panel::Controls {
            // The brightness of a display that is off does nothing.
            let built_in = self
                .desk
                .outputs()
                .iter()
                .any(|output| output.starts_with("eDP") || output.starts_with("LVDS"));
            self.backlight = built_in.then(device::backlight).flatten();
            tasks.push(Task::perform(night_light(), Message::Night));
        }
        if let Some((_, open)) = &mut self.open {
            *open = panel;
        } else {
            let output = bar
                .and_then(|bar| self.bars.get(&bar).cloned())
                .or_else(|| self.desk.focused_output().map(str::to_owned));
            let (id, task) = Message::layershell_open(NewLayerShellSettings {
                size: None,
                // Covers the toasts already showing.
                layer: Layer::Overlay,
                anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
                // Leaves the bar uncovered, so its other parts still work.
                exclusive_zone: Some(0),
                margin: None,
                keyboard_interactivity: KeyboardInteractivity::Exclusive,
                output_option: output.map_or(OutputOption::Active, OutputOption::OutputName),
                events_transparent: false,
                namespace: Some("tivi-panel".into()),
            });
            self.open = Some((id, panel));
            tasks.push(task);
            tasks.push(Task::future(status::hold_toasts(true)).discard());
        }
        self.enter();
        Task::batch(tasks)
    }

    /// Starts at the top of a panel or menu.
    fn enter(&mut self) {
        self.first = 0;
        self.focus = self.items().into_iter().flatten().next();
    }

    fn close(&mut self) -> Task<Message> {
        self.error = None;
        match self.open.take() {
            Some((id, _)) => Task::batch([
                Task::done(Message::RemoveWindow(id)),
                Task::future(status::hold_toasts(false)).discard(),
            ]),
            None => Task::none(),
        }
    }

    fn fail(&mut self, error: &str) {
        eprintln!("tivi bar: {error}");
        self.error = Some("That didn’t work. Try again.".into());
    }

    /// The panel's items as rows, for moving with the arrow keys.
    fn items(&self) -> Vec<Vec<Item>> {
        let Some((_, panel)) = &self.open else {
            return Vec::new();
        };
        match panel {
            Panel::Controls => {
                let mut rows: Vec<Vec<Item>> =
                    self.tiles().chunks(2).map(<[Item]>::to_vec).collect();
                rows.push(vec![Item::Volume]);
                if self.backlight.is_some() {
                    rows.push(vec![Item::Brightness]);
                }
                if self.media.is_some() {
                    rows.push(vec![Item::Previous, Item::Play, Item::Next]);
                }
                if !self.tray.is_empty() {
                    rows.push((0..self.tray.len()).map(Item::Tray).collect());
                }
                rows.push(vec![Item::Settings, Item::Power]);
                rows
            }
            Panel::Notices => {
                let past = self.notices.past.iter();
                let mut rows: Vec<_> = past.map(|past| vec![Item::Notice(past.id)]).collect();
                if !rows.is_empty() {
                    rows.insert(0, vec![Item::ClearAll]);
                }
                rows.push(vec![Item::Quiet]);
                rows
            }
            Panel::Menu { path, .. } => {
                let back = (!path.is_empty()).then(|| vec![Item::Back]);
                let choices = self.choices().iter().enumerate();
                let usable = choices
                    .filter(|(_, choice)| choice.enabled)
                    .map(|(index, _)| vec![Item::Choice(index)]);
                back.into_iter().chain(usable).collect()
            }
        }
    }

    fn tiles(&self) -> Vec<Item> {
        [
            (Item::Wifi, self.network.has_wifi),
            (Item::Bluetooth, self.bluetooth.is_some()),
            (Item::Quiet, true),
            (Item::Night, self.night.is_some()),
            (Item::Microphone, self.sound.mic_muted.is_some()),
            (Item::Profile, self.profile.is_some()),
        ]
        .into_iter()
        .filter_map(|(item, there)| there.then_some(item))
        .collect()
    }

    /// The menu or submenu in view.
    fn choices(&self) -> &[Choice] {
        let Some((_, Panel::Menu { choices, path, .. })) = &self.open else {
            return &[];
        };
        path.iter()
            .try_fold(choices, |menu, at| {
                menu.get(*at).map(|choice| &choice.inner)
            })
            .map_or(&[], Vec::as_slice)
    }

    /// Falls back to the first item when the focused one has gone.
    fn focused(&self) -> Option<Item> {
        let items: Vec<_> = self.items().into_iter().flatten().collect();
        self.focus
            .filter(|focus| items.contains(focus))
            .or(items.first().copied())
    }

    fn step(&mut self, step: Step) -> Task<Message> {
        let Some(focus) = self.focused() else {
            return Task::none();
        };
        let level = match focus {
            Item::Volume => Some(self.sound.percent),
            Item::Brightness => self.backlight.as_ref().map(|light| light.percent),
            _ => None,
        };
        if let Some(level) = level {
            match step {
                Step::Left => return self.set_level(focus, level.saturating_sub(STEP)),
                Step::Right => return self.set_level(focus, level + STEP),
                _ => {}
            }
        }
        self.focus = moved(&self.items(), focus, step);
        self.scroll();
        Task::none()
    }

    /// Keeps the focused entry of a long list in view.
    fn scroll(&mut self) {
        let focus = self.focused();
        let (at, count, room) = match &self.open {
            Some((_, Panel::Notices)) => {
                let past = &self.notices.past;
                let at = match focus {
                    Some(Item::Notice(id)) => past.iter().position(|past| past.id == id),
                    Some(Item::Quiet) => past.len().checked_sub(1),
                    _ => None,
                };
                (at.unwrap_or(0), past.len(), NOTICES_SHOWN)
            }
            Some((_, Panel::Menu { .. })) => {
                let at = match focus {
                    Some(Item::Choice(at)) => at,
                    _ => 0,
                };
                (at, self.choices().len(), CHOICES_SHOWN)
            }
            _ => return,
        };
        self.first = in_view(self.first, at, count, room).start;
    }

    fn act(&mut self, item: Item) -> Task<Message> {
        self.error = None;
        let done = Message::Done;
        match item {
            Item::Wifi => {
                self.network.wifi_on = !self.network.wifi_on;
                Task::perform(status::set_wifi(self.network.wifi_on), done)
            }
            Item::Bluetooth => match &mut self.bluetooth {
                Some(bluetooth) => {
                    bluetooth.on = !bluetooth.on;
                    let adapter = bluetooth.adapter.clone();
                    Task::perform(status::set_bluetooth(adapter, bluetooth.on), done)
                }
                None => Task::none(),
            },
            Item::Quiet => Task::perform(status::set_quiet(!self.notices.quiet), done),
            Item::Night => match self.night {
                Some(on) => Task::perform(set_night_light(!on), Message::Night),
                None => Task::none(),
            },
            Item::Microphone => Task::perform(device::toggle_mic(), done),
            Item::Profile => {
                let next = match self.profile.as_deref() {
                    Some("power-saver") => "balanced",
                    Some("balanced") => "performance",
                    _ => "power-saver",
                };
                Task::perform(status::set_profile(next), done)
            }
            Item::Volume => Task::perform(device::toggle_mute(), done),
            Item::Brightness => Task::none(),
            Item::Previous | Item::Play | Item::Next => match &self.media {
                Some(media) => {
                    let method = match item {
                        Item::Previous => "Previous",
                        Item::Play => "PlayPause",
                        _ => "Next",
                    };
                    Task::perform(status::play(media.player.clone(), method), done)
                }
                None => Task::none(),
            },
            Item::Tray(index) => self.update(Message::TrayClick(index, None)),
            Item::Settings => self.show("settings"),
            Item::Power => self.show("power"),
            Item::ClearAll => Task::perform(status::dismiss_all(), done),
            Item::Notice(id) => {
                let past = &self.notices.past;
                if past.iter().any(|past| past.id == id && past.opens) {
                    Task::batch([self.close(), Task::perform(status::invoke(id), done)])
                } else {
                    self.dismiss(id)
                }
            }
            Item::Back => self.update(Message::Escape),
            Item::Choice(index) => {
                let Some(choice) = self.choices().get(index).filter(|choice| choice.enabled) else {
                    return Task::none();
                };
                let (id, deeper) = (choice.id, !choice.inner.is_empty());
                let Some((_, Panel::Menu { target, path, .. })) = &mut self.open else {
                    return Task::none();
                };
                if deeper {
                    path.push(index);
                    self.enter();
                    return Task::none();
                }
                let chosen = Task::perform(tray::choose(target.clone(), id), done);
                Task::batch([self.close(), chosen])
            }
        }
    }

    /// The settings page or menu behind an item.
    fn more(&mut self, item: Item) -> Task<Message> {
        match item {
            Item::Wifi => self.show("network"),
            Item::Bluetooth => self.show("bluetooth"),
            Item::Microphone | Item::Volume => self.show("audio"),
            Item::Brightness | Item::Night => self.show("display"),
            Item::Tray(index) => self.update(Message::TrayMenu(index, None)),
            _ => self.act(item),
        }
    }

    /// Opens one of Tivi's pages.
    fn show(&mut self, page: &'static str) -> Task<Message> {
        Task::batch([
            self.close(),
            Task::perform(apps::open_page(page), Message::Done),
        ])
    }

    fn dismiss(&mut self, id: u32) -> Task<Message> {
        // Stay at the same place in the list.
        let past = &self.notices.past;
        if let Some(at) = past.iter().position(|past| past.id == id) {
            let next = past.get(at + 1).or_else(|| past.get(at.checked_sub(1)?));
            self.focus = next.map(|past| Item::Notice(past.id));
        }
        Task::perform(status::dismiss(id), Message::Done)
    }

    fn set_level(&mut self, item: Item, percent: u32) -> Task<Message> {
        self.focus = Some(item);
        let percent = percent.min(100);
        let sending = if item == Item::Volume {
            self.sound.percent = percent;
            &mut self.volume
        } else {
            let Some(light) = &mut self.backlight else {
                return Task::none();
            };
            light.percent = percent.max(1);
            &mut self.brightness
        };
        sending.wanted = percent;
        if sending.sent.is_some() {
            return Task::none();
        }
        sending.sent = Some(percent);
        self.send_level(item, percent)
    }

    fn send_level(&self, item: Item, percent: u32) -> Task<Message> {
        let set = move |result| Message::LevelSet(item, result);
        match (&self.backlight, item) {
            (_, Item::Volume) => Task::perform(device::set_volume(percent), set),
            (Some(light), _) => Task::perform(device::set_backlight(light.clone(), percent), set),
            _ => Task::none(),
        }
    }

    fn level_set(&mut self, item: Item, result: Result<(), String>) -> Task<Message> {
        let sending = if item == Item::Volume {
            &mut self.volume
        } else {
            &mut self.brightness
        };
        let wanted = sending.wanted;
        let again = result.is_ok() && sending.sent != Some(wanted);
        sending.sent = again.then_some(wanted);
        if let Err(error) = result {
            self.fail(&error);
        }
        if again {
            self.send_level(item, wanted)
        } else {
            Task::none()
        }
    }

    fn nudge(&self, item: Item, delta: mouse::ScrollDelta) -> Message {
        let level = match item {
            Item::Volume => self.sound.percent,
            _ => self.backlight.as_ref().map_or(0, |light| light.percent),
        };
        let change = (-rows(delta) * STEP as f32).round() as i32;
        if change == 0 {
            return Message::Wheel(0.0);
        }
        Message::Level(item, level.saturating_add_signed(change))
    }

    fn view(&self, id: window::Id) -> Element<'_, Message> {
        match &self.open {
            Some((open, panel)) if *open == id => self.panel(panel),
            _ => self.bar(id),
        }
    }

    fn bar(&self, id: window::Id) -> Element<'_, Message> {
        let output = self.bars.get(&id).map_or("", String::as_str);
        let spaces = self.desk.on(output).map(|workspace| {
            let used = workspace.active_window_id.is_some();
            let dots = dots::space(workspace.is_active, used, workspace.is_urgent);
            button(container(ui::picture(dots)).center_y(Fill))
                .height(Fill)
                .padding([0, 4])
                .on_press(Message::Workspace(workspace.id))
                .style(|_, status| ui::control_style(false, status))
                .into()
        });
        let spaces = mouse_area(row(spaces)).on_scroll(|delta| match rows(delta) {
            0.0 => Message::Wheel(0.0),
            rows => Message::NextWorkspace(rows > 0.0),
        });
        let title = self.desk.title(output).unwrap_or_default();
        let left = row![spaces, small(ui::shorten(title, 60), ui::MUTED)]
            .spacing(12)
            .align_y(Alignment::Center);

        let shown = |panel: &Panel| {
            let open = self.open.as_ref();
            open.is_some_and(|(_, open)| open.same(panel))
        };
        let tint = |panel: &Panel| if shown(panel) { ui::YOU } else { ui::MUTED };
        let part = |content: Element<'static, Message>, panel: Panel| {
            button(container(content).center_y(Fill))
                .height(Fill)
                .padding([0, 8])
                .on_press(Message::Toggle(panel, Some(id)))
                .style(|_, status| ui::control_style(false, status))
        };
        let mut right = row![].align_y(Alignment::Center);
        for (index, icon) in self.tray.iter().enumerate() {
            let graphic = ui::app_icon(icon.graphic.clone(), 18);
            let control = button(container(graphic).center_y(Fill))
                .height(Fill)
                .padding([0, 7])
                .on_press(Message::TrayClick(index, Some(id)))
                .style(|_, status| ui::control_style(false, status));
            right =
                right.push(mouse_area(control).on_right_press(Message::TrayMenu(index, Some(id))));
        }
        let controls = tint(&Panel::Controls);
        if let Some(media) = self.media.as_ref().filter(|media| media.playing) {
            let label = small(ui::shorten(&media.title, 28), controls);
            let content = row![ui::symbol(icon!("music"), 18, controls), label]
                .spacing(7)
                .align_y(Alignment::Center);
            right = right.push(part(content.into(), Panel::Controls));
        }
        let network: &'static [u8] = if self.network.wired {
            icon!("wired")
        } else {
            icon!("network")
        };
        right = right.push(part(ui::symbol(network, 18, controls), Panel::Controls));
        let sound = part(ui::symbol(self.sound_icon(), 18, controls), Panel::Controls);
        right = right.push(
            mouse_area(sound)
                .on_right_press(Message::Act(Item::Volume))
                .on_scroll(|delta| self.nudge(Item::Volume, delta)),
        );
        let bell: &'static [u8] = if self.notices.quiet {
            icon!("quiet")
        } else {
            icon!("bell")
        };
        let waiting = (!self.notices.past.is_empty()).then(|| ui::mark(ui::SYSTEM));
        let bell = row![ui::symbol(bell, 18, tint(&Panel::Notices))]
            .extend(waiting)
            .spacing(5)
            .align_y(Alignment::Center);
        right = right.push(part(bell.into(), Panel::Notices));
        if let Some(battery) = &self.battery {
            right = right.push(part(charge(battery, false), Panel::Controls));
        }

        let sides = row![left, Space::new().width(Fill), right]
            .height(Fill)
            .align_y(Alignment::Center);
        let clock = container(ui::picture(dots::digits(&self.clock, 20))).center(Fill);
        // Nothing in the middle takes clicks, so the sides go on top.
        let bar = stack![clock, container(sides).padding([0, 10])];
        // The rest of the bar closes a panel, like anywhere else outside it.
        mouse_area(
            container(bar)
                .width(Fill)
                .height(Fill)
                .style(|_| container::Style::default().background(Color::BLACK)),
        )
        .on_press(Message::Close)
        .into()
    }

    fn sound_icon(&self) -> &'static [u8] {
        if self.sound.muted {
            icon!("muted")
        } else {
            icon!("audio")
        }
    }

    fn panel<'a>(&'a self, panel: &'a Panel) -> Element<'a, Message> {
        let (width, content) = match panel {
            Panel::Controls => (CONTROLS_WIDTH, self.controls()),
            Panel::Notices => (NOTICES_WIDTH, self.past()),
            Panel::Menu { title, path, .. } => (MENU_WIDTH, self.menu(title, path)),
        };
        let error = self.error.as_ref().map(|error| {
            let error = row![ui::mark(ui::FAILED), small(error.clone(), ui::TEXT)]
                .spacing(10)
                .align_y(Alignment::Center);
            container(error).padding([10, 18]).into()
        });
        let plate = container(column![content].extend(error))
            .width(width)
            .padding(1)
            .style(|_| ui::plate_style(16.0).background(ui::PANEL));
        mouse_area(
            container(opaque(plate))
                .align_right(Fill)
                .height(Fill)
                .padding([10, 12]),
        )
        .on_press(Message::Close)
        .into()
    }

    fn controls(&self) -> Element<'_, Message> {
        let focus = self.focused();
        let tiles = self.tiles();
        let mut grid = column![].spacing(9);
        for pair in tiles.chunks(2) {
            let cells = pair.iter().map(|item| self.tile(*item, focus));
            let gap = (pair.len() == 1).then(|| Space::new().width(Fill).into());
            grid = grid.push(row(cells).extend(gap).spacing(9));
        }
        let percent = self.sound.percent;
        let note = if self.sound.muted {
            "Muted".into()
        } else {
            format!("{percent}%")
        };
        let mut body = column![
            grid,
            Space::new().height(8),
            self.level(Item::Volume, self.sound_icon(), percent, note, focus),
        ]
        .padding(16);
        if let Some(light) = &self.backlight {
            let percent = light.percent;
            let note = format!("{percent}%");
            body = body.push(self.level(Item::Brightness, icon!("sun"), percent, note, focus));
        }
        let divide = || column![Space::new().height(8), line(), Space::new().height(10)];
        if let Some(media) = &self.media {
            let title = text(ui::shorten(&media.title, 24))
                .size(16)
                .color(ui::FOCUS_TEXT)
                .wrapping(text::Wrapping::None);
            let artist = (!media.artist.is_empty())
                .then(|| small(ui::shorten(&media.artist, 28), ui::MUTED).into());
            let words = column![title].extend(artist);
            let play: &'static [u8] = if media.playing {
                icon!("pause")
            } else {
                icon!("play")
            };
            let about = row![
                ui::symbol(icon!("music"), 22, ui::MUTED),
                container(words).width(Fill).clip(true),
                round(Item::Previous, icon!("skip-back"), focus),
                round(Item::Play, play, focus),
                round(Item::Next, icon!("skip-next"), focus),
            ]
            .spacing(6)
            .align_y(Alignment::Center);
            body = body.push(divide()).push(about);
        }
        if !self.tray.is_empty() {
            let icons = self.tray.iter().enumerate().map(|(index, icon)| {
                let item = Item::Tray(index);
                let graphic = ui::app_icon(icon.graphic.clone(), 20);
                mouse_area(spot(item, graphic, focus))
                    .on_right_press(Message::More(item))
                    .into()
            });
            body = body.push(divide()).push(row(icons).spacing(4).wrap());
        }
        let battery = self.battery.as_ref().map(|battery| charge(battery, true));
        let foot = row![]
            .extend(battery)
            .push(Space::new().width(Fill))
            .push(round(Item::Settings, icon!("settings"), focus))
            .push(round(Item::Power, icon!("power"), focus))
            .spacing(4)
            .align_y(Alignment::Center);
        column![body, line(), container(foot).padding([6, 14])].into()
    }

    /// An item's icon, name and state, and whether it is on.
    fn about(&self, item: Item) -> (&'static [u8], &'static str, String, bool) {
        let on_off = |on: bool| if on { "On" } else { "Off" }.to_owned();
        match item {
            Item::Wifi => {
                let on = self.network.wifi_on;
                let state = match &self.network.wifi {
                    Some(name) if on => name.clone(),
                    None if on => "Not connected".into(),
                    _ => "Off".into(),
                };
                (icon!("network"), "Wi-Fi", state, on)
            }
            Item::Bluetooth => {
                let found = self.bluetooth.clone().unwrap_or_default();
                let device = found.device.filter(|_| found.on);
                let state = device.unwrap_or_else(|| on_off(found.on));
                (icon!("bluetooth"), "Bluetooth", state, found.on)
            }
            Item::Quiet => {
                let quiet = self.notices.quiet;
                (icon!("quiet"), "Do not disturb", on_off(quiet), quiet)
            }
            Item::Night => {
                let on = self.night == Some(true);
                (icon!("moon"), "Night light", on_off(on), on)
            }
            Item::Microphone => {
                let on = self.sound.mic_muted == Some(false);
                let state = if on { "On" } else { "Muted" };
                (icon!("mic"), "Microphone", state.into(), on)
            }
            _ => {
                let profile = self.profile.as_deref().unwrap_or_default();
                let state = match profile {
                    "power-saver" => "Power saver",
                    "balanced" => "Balanced",
                    "performance" => "Performance",
                    other => other,
                };
                (
                    icon!("bolt"),
                    "Power",
                    state.into(),
                    profile != "power-saver",
                )
            }
        }
    }

    fn tile(&self, item: Item, focus: Option<Item>) -> Element<'static, Message> {
        let (icon, name, state, on) = self.about(item);
        let focused = focus == Some(item);
        let tint = if on { ui::SYSTEM } else { ui::INACTIVE };
        let words = column![
            small(name, ui::control_text(focused || on)),
            small(ui::shorten(&state, 13), ui::MUTED),
        ];
        let content = row![
            ui::symbol(icon, 20, tint),
            ui::plated_by(words.into(), focused, 4),
        ]
        .spacing(7)
        .align_y(Alignment::Center);
        let main = button(container(content).center_y(Fill))
            .width(Fill)
            .height(Fill)
            .padding(iced::Padding::ZERO.left(11))
            .on_press(Message::Act(item))
            .style(move |_, status| ui::control_style(focused, status));
        let more = matches!(item, Item::Wifi | Item::Bluetooth | Item::Microphone).then(|| {
            button(container(ui::symbol(icon!("chevron"), 15, ui::MUTED)).center_y(Fill))
                .height(Fill)
                .padding([0, 6])
                .on_press(Message::More(item))
                .style(|_, status| ui::control_style(false, status))
                .into()
        });
        let under = focused.then(|| dots::patch(170, TILE - 2));
        let color = match (focused, on) {
            (true, _) => ui::YOU,
            (_, true) => ui::SYSTEM.scale_alpha(0.45),
            _ => ui::HAIRLINE,
        };
        let tile = container(ui::lit(row![main].extend(more).into(), under, TILE - 2))
            .width(Fill)
            .padding(1)
            .style(move |_| {
                let border = Border::default().rounded(11).width(1).color(color);
                container::Style::default().border(border)
            });
        mouse_area(tile).on_right_press(Message::More(item)).into()
    }

    fn level(
        &self,
        item: Item,
        icon: &'static [u8],
        percent: u32,
        note: String,
        focus: Option<Item>,
    ) -> Element<'_, Message> {
        let focused = focus == Some(item);
        // The dots show the level, and an unseen slider over them takes the mouse.
        let unseen = |_: &iced::Theme, _| slider::Style {
            rail: slider::Rail {
                backgrounds: (Color::TRANSPARENT.into(), Color::TRANSPARENT.into()),
                width: 0.0,
                border: Border::default(),
            },
            handle: slider::Handle {
                shape: slider::HandleShape::Circle { radius: 0.0 },
                background: Color::TRANSPARENT.into(),
                border_width: 0.0,
                border_color: Color::TRANSPARENT,
            },
        };
        let dots = dots::level(232, 14, percent, dots::YOU);
        let meter = stack![
            container(ui::picture(dots)).center_y(30),
            slider(0..=100, percent.min(100), move |to| Message::Level(
                item, to
            ))
            .width(232)
            .height(30)
            .style(unseen),
        ];
        let color = if focused { ui::FOCUS_TEXT } else { ui::MUTED };
        let symbol = button(ui::plated_by(ui::symbol(icon, 20, color), focused, 3))
            .padding([3, 2])
            .on_press(Message::Act(item))
            .style(|_, status| ui::control_style(false, status));
        let content = row![
            symbol,
            meter,
            Space::new().width(Fill),
            small(note, ui::control_text(focused)),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let content = container(content).center_y(Fill).padding([0, 4]);
        mouse_area(ui::focus_row(content.into(), focused, 40, 42))
            .on_scroll(move |delta| self.nudge(item, delta))
            .on_right_press(Message::More(item))
            .into()
    }

    fn past(&self) -> Element<'_, Message> {
        let focus = self.focused();
        let past = &self.notices.past;
        let clear = (!past.is_empty()).then(|| word(Item::ClearAll, "Clear all", focus));
        let head = row![
            text("Notifications").size(16).color(ui::FOCUS_TEXT),
            Space::new().width(Fill),
        ]
        .extend(clear)
        .align_y(Alignment::Center);
        let mut list = column![];
        if past.is_empty() {
            let empty = text("Nothing new.").size(16).color(ui::MUTED);
            list = list.push(container(empty).padding([14, 16]));
        }
        let now = Local::now().timestamp().max(0) as u64;
        let shown = in_view(self.first, self.first, past.len(), NOTICES_SHOWN);
        let below = past.len() - shown.end;
        for past in &past[shown] {
            list = list.push(notice(past, now, focus));
        }
        if below > 0 {
            let more = small(format!("{below} more below"), ui::INACTIVE);
            list = list.push(container(more).padding([6, 27]));
        }
        let state = if self.notices.quiet { "On" } else { "Off" };
        let foot = row![
            small("Do not disturb", ui::MUTED),
            Space::new().width(Fill),
            word(Item::Quiet, state, focus),
        ]
        .align_y(Alignment::Center);
        column![
            container(head).padding([8, 16]),
            list,
            line(),
            container(foot).padding([6, 16]),
        ]
        .into()
    }

    fn menu<'a>(&'a self, title: &'a str, path: &[usize]) -> Element<'a, Message> {
        let focus = self.focused();
        let choices = self.choices();
        let heading = if path.is_empty() {
            container(small(ui::shorten(title, 34), ui::INACTIVE)).padding([8, 16])
        } else {
            container(word(Item::Back, "Back", focus)).padding([4, 9])
        };
        let mut list = column![heading];
        let shown = in_view(self.first, self.first, choices.len(), CHOICES_SHOWN);
        let below = choices.len() - shown.end;
        for index in shown {
            let choice = &choices[index];
            let item = Item::Choice(index);
            let focused = focus == Some(item);
            if choice.divided {
                list = list.push(line());
            }
            let color = if choice.enabled {
                ui::control_text(focused)
            } else {
                ui::INACTIVE.scale_alpha(0.7)
            };
            let label = text(ui::shorten(&choice.label, 32))
                .size(15)
                .color(color)
                .wrapping(text::Wrapping::None);
            let deeper = !choice.inner.is_empty();
            let label = container(ui::plated_by(label.into(), focused, 5))
                .width(Fill)
                .clip(true);
            let content = row![label]
                .extend(choice.checked.then(|| ui::mark(ui::SYSTEM)))
                .extend(deeper.then(|| ui::symbol(icon!("chevron"), 15, ui::MUTED)))
                .align_y(Alignment::Center);
            let control = button(container(content).center_y(Fill))
                .width(Fill)
                .height(Fill)
                .padding([0, 10])
                .on_press_maybe(choice.enabled.then_some(Message::Act(item)))
                .style(move |_, status| ui::control_style(focused, status));
            list = list.push(ui::focus_row(control.into(), focused, CHOICE, 220));
        }
        if below > 0 {
            let more = small(format!("{below} more below"), ui::INACTIVE);
            list = list.push(container(more).padding([6, 16]));
        }
        list.push(Space::new().height(6)).into()
    }
}

fn notice(past: &crate::overlay::Past, now: u64, focus: Option<Item>) -> Element<'static, Message> {
    let item = Item::Notice(past.id);
    let focused = focus == Some(item);
    let color = if past.urgent { ui::FAILED } else { ui::SYSTEM };
    let title = text(ui::shorten(&past.title, 34))
        .size(16)
        .color(ui::control_text(focused))
        .wrapping(text::Wrapping::None);
    let about = if past.body.is_empty() {
        &past.app
    } else {
        &past.body
    };
    let words = column![title, small(ui::shorten(about, 38), ui::MUTED)];
    let words = container(ui::plated_by(words.into(), focused, 5))
        .width(Fill)
        .clip(true);
    let content = row![
        ui::mark(color),
        words,
        small(ago(now, past.at), ui::INACTIVE),
    ]
    .spacing(9)
    .align_y(Alignment::Center);
    let main = button(container(content).center_y(Fill))
        .width(Fill)
        .height(Fill)
        .padding([0, 8])
        .on_press(Message::Act(item))
        .style(move |_, status| ui::control_style(focused, status));
    let away = button(container(ui::symbol(icon!("close"), 16, ui::MUTED)).center_y(Fill))
        .height(Fill)
        .padding([0, 8])
        .on_press(Message::Dismissed(past.id))
        .style(|_, status| ui::control_style(false, status));
    ui::focus_row(row![main, away].into(), focused, NOTICE, 280)
}

fn small<'a>(words: impl text::IntoFragment<'a>, color: Color) -> iced::widget::Text<'a> {
    text(words)
        .size(14)
        .color(color)
        .wrapping(text::Wrapping::None)
}

fn line<'a>() -> Element<'a, Message> {
    container(Space::new())
        .width(Fill)
        .height(1)
        .style(|_| container::Style::default().background(ui::HAIRLINE))
        .into()
}

fn round(item: Item, icon: &'static [u8], focus: Option<Item>) -> Element<'static, Message> {
    let color = if focus == Some(item) {
        ui::FOCUS_TEXT
    } else {
        ui::MUTED
    };
    spot(item, ui::symbol(icon, 20, color), focus)
}

/// A small square control.
fn spot(
    item: Item,
    graphic: Element<'static, Message>,
    focus: Option<Item>,
) -> Element<'static, Message> {
    let focused = focus == Some(item);
    let control = button(container(ui::plated_by(graphic, focused, 2)).center(Fill))
        .width(Fill)
        .height(Fill)
        .padding(0)
        .on_press(Message::Act(item))
        .style(move |_, status| ui::control_style(focused, status));
    let under = focused.then(|| dots::patch(36, 36));
    container(ui::lit(control.into(), under, 36))
        .width(36)
        .into()
}

fn word(item: Item, label: &'static str, focus: Option<Item>) -> Element<'static, Message> {
    let focused = focus == Some(item);
    let color = if focused { ui::YOU } else { ui::MUTED };
    button(small(label, color))
        .padding([5, 7])
        .on_press(Message::Act(item))
        .style(move |_, status| {
            let mut style = ui::control_style(false, status);
            if focused {
                style.border = style.border.width(1).color(ui::YOU);
            }
            style
        })
        .into()
}

fn charge(battery: &Battery, full: bool) -> Element<'static, Message> {
    let tint = if battery.percent <= 15 && !battery.charging {
        dots::FAILED
    } else {
        dots::SYSTEM
    };
    let meter = ui::picture(dots::level(46, 10, battery.percent, tint));
    let mut note = format!("{}%", battery.percent);
    if full && let Some(minutes) = battery.minutes {
        let end = if battery.charging {
            "until full"
        } else {
            "left"
        };
        let (hours, minutes) = (minutes / 60, minutes % 60);
        note += &match hours {
            0 => format!(", {minutes} min {end}"),
            _ => format!(", {hours} h {minutes} min {end}"),
        };
    } else if full && battery.charging {
        note += ", plugged in";
    }
    let bolt = battery
        .charging
        .then(|| ui::symbol(icon!("bolt"), 14, ui::SYSTEM));
    row![meter]
        .extend(bolt)
        .push(small(note, ui::MUTED))
        .spacing(7)
        .align_y(Alignment::Center)
        .into()
}

fn ago(now: u64, at: u64) -> String {
    match now.saturating_sub(at) / 60 {
        0 => "now".into(),
        minutes @ 1..60 => format!("{minutes} min"),
        minutes @ 60..1440 => format!("{} h", minutes / 60),
        minutes => format!("{} d", minutes / 1440),
    }
}

/// The part of a list to show: from `first`, moved as little as keeps `at` in view.
fn in_view(first: usize, at: usize, count: usize, room: usize) -> Range<usize> {
    let first = first
        .min(at)
        .max((at + 1).saturating_sub(room))
        .min(count.saturating_sub(room));
    first..count.min(first + room)
}

fn moved(items: &[Vec<Item>], from: Item, step: Step) -> Option<Item> {
    let (row, column) = items.iter().enumerate().find_map(|(row, items)| {
        let column = items.iter().position(|item| *item == from)?;
        Some((row, column))
    })?;
    let near = |row: usize| {
        let items = items.get(row)?;
        items.get(column.min(items.len().checked_sub(1)?)).copied()
    };
    let flat: Vec<_> = items.iter().flatten().copied().collect();
    let at = flat.iter().position(|item| *item == from)?;
    let to = match step {
        Step::Up => row.checked_sub(1).and_then(near),
        Step::Down => near(row + 1),
        Step::Left => column.checked_sub(1).map(|column| items[row][column]),
        Step::Right => items[row].get(column + 1).copied(),
        Step::Forward => flat.get((at + 1) % flat.len()).copied(),
        Step::Backward => flat.get((at + flat.len() - 1) % flat.len()).copied(),
        Step::First => flat.first().copied(),
        Step::Last => flat.last().copied(),
    };
    Some(to.unwrap_or(from))
}

/// `None` when the tool for it is not installed.
async fn night_light() -> Option<bool> {
    let installed = std::env::split_paths(&std::env::var_os("PATH")?)
        .any(|folder| folder.join("gammastep").is_file());
    if !installed {
        return None;
    }
    let active = tokio::process::Command::new("systemctl")
        .args(["--user", "is-active", "--quiet", NIGHT_UNIT])
        .status()
        .await;
    Some(active.is_ok_and(|status| status.success()))
}

/// Runs as its own unit, so it outlives the bar. Answers with the new state.
async fn set_night_light(on: bool) -> Option<bool> {
    let mut command = if on {
        let mut command = tokio::process::Command::new("systemd-run");
        command.args(["--user", "--collect", "--quiet", "--unit", NIGHT_UNIT]);
        command.args(["--property", "PartOf=graphical-session.target"]);
        command.args(["gammastep", "-m", "wayland", "-P", "-O", "4000"]);
        command
    } else {
        let mut command = tokio::process::Command::new("systemctl");
        command.args(["--user", "stop", NIGHT_UNIT]);
        command
    };
    if let Err(error) = command.status().await {
        eprintln!("tivi bar: night light: {error}");
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    night_light().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(panel: Panel) -> Bar {
        let mut bar = Bar::default();
        let _ = bar.toggle(panel, None);
        bar
    }

    fn past(id: u32) -> crate::overlay::Past {
        crate::overlay::Past {
            id,
            app: "app".into(),
            title: format!("notice {id}"),
            body: String::new(),
            urgent: false,
            opens: false,
            at: 0,
        }
    }

    fn choice(id: i32, enabled: bool, inner: Vec<Choice>) -> Choice {
        Choice {
            id,
            label: "x".into(),
            enabled,
            checked: false,
            divided: false,
            inner,
        }
    }

    #[test]
    fn arrows_move_through_the_controls() {
        let mut bar = open(Panel::Controls);
        bar.sound.mic_muted = Some(false);
        bar.media = Some(Media::default());
        assert_eq!(bar.focused(), Some(Item::Quiet));
        for (step, item) in [
            (Step::Right, Item::Microphone),
            (Step::Right, Item::Microphone),
            (Step::Down, Item::Volume),
            (Step::Down, Item::Previous),
            (Step::Right, Item::Play),
            (Step::Down, Item::Power),
            (Step::Down, Item::Power),
            (Step::Forward, Item::Quiet),
            (Step::Last, Item::Power),
        ] {
            let _ = bar.step(step);
            assert_eq!(bar.focused(), Some(item), "{step:?}");
        }
    }

    #[test]
    fn left_and_right_change_a_level_and_only_the_last_is_sent_next() {
        let mut bar = open(Panel::Controls);
        bar.sound.percent = 98;
        bar.focus = Some(Item::Volume);
        let _ = bar.step(Step::Right);
        assert_eq!((bar.sound.percent, bar.volume.sent), (100, Some(100)));
        let _ = bar.step(Step::Left);
        let _ = bar.step(Step::Left);
        assert_eq!((bar.sound.percent, bar.volume.sent), (90, Some(100)));
        let _ = bar.learn(Update::Sound(Sound {
            percent: 100,
            ..Sound::default()
        }));
        assert_eq!(bar.sound.percent, 90);
        let _ = bar.level_set(Item::Volume, Ok(()));
        assert_eq!(bar.volume.sent, Some(90));
        let _ = bar.level_set(Item::Volume, Ok(()));
        assert_eq!(bar.volume.sent, None);
    }

    #[test]
    fn long_lists_follow_the_focus() {
        assert_eq!(in_view(0, 0, 3, 7), 0..3);
        assert_eq!(in_view(0, 9, 20, 7), 3..10);
        assert_eq!(in_view(5, 2, 20, 7), 2..9);
        assert_eq!(in_view(18, 18, 20, 7), 13..20);
        let mut bar = open(Panel::Notices);
        bar.notices.past = (0..20).rev().map(past).collect();
        let _ = bar.step(Step::Last);
        assert_eq!((bar.focused(), bar.first), (Some(Item::Quiet), 13));
        let _ = bar.step(Step::First);
        assert_eq!((bar.focused(), bar.first), (Some(Item::ClearAll), 0));
    }

    #[test]
    fn dismissing_moves_to_the_next_notice() {
        let mut bar = open(Panel::Notices);
        bar.notices.past = vec![past(3), past(2), past(1)];
        let _ = bar.dismiss(2);
        assert_eq!(bar.focus, Some(Item::Notice(1)));
        let _ = bar.dismiss(1);
        assert_eq!(bar.focus, Some(Item::Notice(2)));
    }

    #[test]
    fn menus_skip_disabled_choices_and_back_out_of_submenus() {
        let menu = || Panel::Menu {
            title: "app".into(),
            target: tray::Target::default(),
            choices: vec![
                choice(1, false, Vec::new()),
                choice(2, true, vec![choice(3, true, Vec::new())]),
            ],
            path: Vec::new(),
        };
        let mut bar = open(menu());
        assert_eq!(bar.focused(), Some(Item::Choice(1)));
        let _ = bar.act(Item::Choice(1));
        assert_eq!(bar.choices()[0].id, 3);
        let _ = bar.update(Message::Escape);
        assert_eq!(bar.choices().len(), 2);
        let _ = bar.toggle(menu(), None);
        assert!(bar.open.is_none());
    }

    #[test]
    fn times_read_shortly() {
        let times = [30, 60, 3600, 90_000].map(|gone| ago(100_000, 100_000 - gone));
        assert_eq!(times, ["now", "1 min", "1 h", "1 d"]);
    }
}
