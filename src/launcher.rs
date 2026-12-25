//! The panel that `tivi open` summons on a desktop: search, open windows, apps
//! and settings.

use std::error::Error;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use iced::keyboard::{self, Key, key::Named};
use iced::widget::{
    Space, button, column, container, mouse_area, opaque, operation, row, text, text_input,
};
use iced::{Border, Color, Element, Event, Fill, Subscription, Task, event, mouse};
use iced_layershell::reexport::{Anchor, KeyboardInteractivity, Layer};
use iced_layershell::settings::{LayerShellSettings, Settings};
use iced_layershell::to_layer_message;
use zbus::fdo::RequestNameFlags;

use crate::apps::{self, OpenWindow, Place, Registered};
use crate::glide::glide;
use crate::ui::app_art;
use crate::{clips, device, dots, mode, session, ui};

const NAME: &str = "io.github.rfhold.Tivi.Launcher";
const PATH: &str = "/io/github/rfhold/Tivi/Launcher";
const SEARCH: &str = "search";
const WIDTH: u32 = 860;
const LIST_WIDTH: u32 = 500;
const LIST_HEIGHT: u32 = 408;
const ROW: u32 = 44;
const CAPTION: u32 = 34;
const LOCK: &str = "lock";
const SLEEP: &str = "sleep";
const LOG_OUT: &str = "log-out";
const MODE: &str = "mode";
const PAGE: i32 = 6;
const SCROLL_ROW: f32 = 40.0;

/// Pages that open in a window of their own, with the word `tivi` takes, and
/// what else can be done from here.
const PAGES: [(&str, &str, &str); 13] = [
    ("Wi-Fi / Network", "Settings", "network"),
    ("Bluetooth", "Settings", "bluetooth"),
    ("Display", "Settings", "display"),
    ("Audio", "Settings", "audio"),
    ("Keyboard, Touchpad & Mouse", "Settings", "input"),
    ("Default Apps", "Settings", "default-apps"),
    ("Lock & Sleep Times", "Settings", "idle-times"),
    ("Update", "Settings", "update"),
    ("Power", "Sleep, restart, shut down", "power"),
    ("Lock", "Session", LOCK),
    ("Sleep", "Session", SLEEP),
    ("Log Out", "Session", LOG_OUT),
    ("Switch to HTPC Mode", "For a TV", MODE),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Window(usize),
    App(usize),
    Page(usize),
    Clip(usize),
}

impl Entry {
    fn section(self) -> &'static str {
        match self {
            Self::Window(_) => "Open windows",
            Self::App(_) => "Apps",
            Self::Page(_) => "Settings and session",
            Self::Clip(_) => "Copied text",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    Open,
    NewWindow,
    BringHere,
    Close,
}

#[to_layer_message]
#[derive(Debug, Clone)]
enum Message {
    Search(String),
    Move(i32),
    Scrolled(f32),
    Select(usize),
    Pick(usize),
    Act(Act),
    Done(Result<(), String>),
    Windows(Result<Vec<OpenWindow>, String>),
    Dismiss,
}

struct Launcher {
    query: String,
    apps: Vec<Registered>,
    windows: Vec<OpenWindow>,
    /// Lists copied text and nothing else.
    clips: Option<Vec<String>>,
    found: Vec<Entry>,
    selected: usize,
    scrolled: f32,
    busy: bool,
    error: Option<String>,
}

/// Searches apps and windows, or copied text.
pub(crate) fn run(clipboard: bool) -> Result<(), Box<dyn Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // Opening it again puts it away.
    let _connection = match runtime.block_on(claim()) {
        Ok(Some(connection)) => Some(connection),
        Ok(None) => return Ok(()),
        Err(error) => {
            eprintln!("tivi launcher: {error}");
            None
        }
    };
    // A panel under this would keep the keyboard.
    let _ = runtime.block_on(crate::bar::ask(""));
    let (apps, windows) = if clipboard {
        (Vec::new(), Ok(Vec::new()))
    } else {
        runtime.block_on(async { tokio::join!(apps::installed(), apps::open()) })
    };
    let clips = clipboard.then(clips::all);
    std::thread::spawn(move || runtime.block_on(std::future::pending::<()>()));
    let start = move || {
        let mut launcher = Launcher::new(apps.clone());
        launcher.clips = clips.clone();
        launcher.show_windows(windows.clone());
        (launcher, operation::focus(SEARCH))
    };
    iced_layershell::application(
        start,
        || "tivi-launcher".to_owned(),
        Launcher::update,
        Launcher::view,
    )
    .subscription(|_: &Launcher| -> Subscription<Message> { event::listen_with(input) })
    .style(|_: &Launcher, _: &iced::Theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: ui::TEXT,
    })
    .settings(Settings {
        layer_settings: LayerShellSettings {
            anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            layer: Layer::Overlay,
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            ..Default::default()
        },
        ..Default::default()
    })
    .run()?;
    Ok(())
}

struct Remote;

#[zbus::interface(name = "io.github.rfhold.Tivi.Launcher")]
impl Remote {
    fn close(&self) {
        std::process::exit(0);
    }
}

/// Takes the launcher's name, or closes the launcher that has it.
async fn claim() -> zbus::Result<Option<zbus::Connection>> {
    let connection = zbus::connection::Builder::session()
        .serve_at(PATH, Remote)
        .build()
        .await?;
    match connection
        .request_name_with_flags(NAME, RequestNameFlags::DO_NOT_QUEUE)
        .await
    {
        Ok(_) => Ok(Some(connection)),
        Err(zbus::Error::NameTaken) => {
            // It exits instead of answering.
            let _ = connection
                .call_method(Some(NAME), PATH, Some(NAME), "Close", &())
                .await;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn input(event: Event, status: event::Status, _: iced::window::Id) -> Option<Message> {
    match event {
        Event::Mouse(mouse::Event::WheelScrolled { delta }) if status == event::Status::Ignored => {
            Some(Message::Scrolled(match delta {
                mouse::ScrollDelta::Lines { y, .. } => -y,
                mouse::ScrollDelta::Pixels { y, .. } => -y / SCROLL_ROW,
            }))
        }
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Back)) => Some(Message::Dismiss),
        // The search box sees keys first, so these ignore whether it took them.
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modifiers,
            repeat,
            ..
        }) => match key.as_ref() {
            Key::Named(Named::Escape) => Some(Message::Dismiss),
            Key::Named(Named::ArrowUp) => Some(Message::Move(-1)),
            Key::Named(Named::ArrowDown) => Some(Message::Move(1)),
            Key::Named(Named::Tab) if modifiers.shift() => Some(Message::Move(-1)),
            Key::Named(Named::Tab) => Some(Message::Move(1)),
            Key::Named(Named::PageUp) => Some(Message::Move(-PAGE)),
            Key::Named(Named::PageDown) => Some(Message::Move(PAGE)),
            Key::Named(Named::Enter) if !repeat => Some(Message::Act(if modifiers.shift() {
                Act::NewWindow
            } else if modifiers.control() {
                Act::BringHere
            } else {
                Act::Open
            })),
            Key::Character("w") if modifiers.control() && !repeat => Some(Message::Act(Act::Close)),
            _ => None,
        },
        _ => None,
    }
}

impl Launcher {
    fn new(apps: Vec<Registered>) -> Self {
        let mut launcher = Self {
            query: String::new(),
            apps,
            windows: Vec::new(),
            clips: None,
            found: Vec::new(),
            selected: 0,
            scrolled: 0.0,
            busy: false,
            error: None,
        };
        launcher.search();
        launcher
    }

    fn show_windows(&mut self, windows: Result<Vec<OpenWindow>, String>) {
        match windows {
            Ok(windows) => self.windows = windows,
            Err(error) => {
                eprintln!("tivi launcher: {error}");
                self.error = Some("Couldn’t read the open windows.".into());
            }
        }
        self.search();
    }

    fn search(&mut self) {
        self.found = match &self.clips {
            Some(clips) => find_clips(&self.query, clips),
            None => find(&self.query, &self.windows, &self.apps),
        };
        self.select(self.selected);
    }

    fn select(&mut self, index: usize) {
        self.selected = index.min(self.found.len().saturating_sub(1));
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Search(query) => {
                self.query = query;
                self.error = None;
                self.selected = 0;
                self.search();
            }
            Message::Move(rows) => self.select(self.selected.saturating_add_signed(rows as isize)),
            Message::Scrolled(rows) => {
                self.scrolled += rows;
                let whole = self.scrolled.trunc();
                self.scrolled -= whole;
                self.select(self.selected.saturating_add_signed(whole as isize));
            }
            Message::Select(index) => self.select(index),
            Message::Pick(index) => {
                self.select(index);
                return self.act(Act::Open);
            }
            Message::Act(act) => return self.act(act),
            Message::Done(Ok(())) | Message::Dismiss => std::process::exit(0),
            Message::Done(Err(error)) => {
                eprintln!("tivi launcher: {error}");
                self.busy = false;
                self.error = Some("That didn’t work. Try again.".into());
            }
            Message::Windows(windows) => {
                self.busy = false;
                self.show_windows(windows);
            }
            _ => {}
        }
        // A click elsewhere takes the cursor out of the search box.
        operation::focus(SEARCH)
    }

    fn act(&mut self, act: Act) -> Task<Message> {
        let Some(&entry) = self.found.get(self.selected) else {
            return Task::none();
        };
        if self.busy || !self.offers(act) {
            return Task::none();
        }
        self.error = None;
        self.busy = true;
        match (entry, act) {
            (Entry::Window(index), Act::Close) => {
                let id = self.windows[index].id;
                Task::perform(
                    async move {
                        apps::close_window(id).await?;
                        // Apps close in their own time, and may ask first.
                        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                        apps::open().await
                    },
                    Message::Windows,
                )
            }
            (Entry::Window(index), Act::BringHere) => {
                Task::perform(apps::bring_here(self.windows[index].id), Message::Done)
            }
            (Entry::Window(index), Act::Open) => {
                Task::perform(apps::focus_window(self.windows[index].id), Message::Done)
            }
            (Entry::App(index), Act::Open) if self.window_of(index).is_some() => {
                let id = self.window_of(index).map(|window| window.id);
                Task::perform(apps::focus_window(id.unwrap_or_default()), Message::Done)
            }
            (Entry::Clip(index), act) => {
                let clips = self.clips.as_mut();
                let Some(clips) = clips.filter(|clips| index < clips.len()) else {
                    return Task::none();
                };
                if act != Act::Close {
                    return Task::done(Message::Done(clips::copy(&clips[index])));
                }
                self.busy = false;
                match clips::remove(&clips[index]) {
                    Ok(()) => drop(clips.remove(index)),
                    Err(error) => {
                        eprintln!("tivi launcher: {error}");
                        self.error = Some("Couldn’t remove it.".into());
                    }
                }
                self.search();
                Task::none()
            }
            (Entry::Page(index), _) if PAGES[index].2 == LOCK => {
                Task::perform(session::lock(), Message::Done)
            }
            (Entry::Page(index), _) if PAGES[index].2 == SLEEP => Task::perform(
                async {
                    device::power_action(device::PowerAction::Sleep)
                        .await
                        .map_err(|error| error.to_string())
                },
                Message::Done,
            ),
            // Niri asks first.
            (Entry::Page(index), _) if PAGES[index].2 == LOG_OUT => {
                let started = std::process::Command::new("niri")
                    .args(["msg", "action", "quit"])
                    .spawn();
                Task::done(Message::Done(
                    started.map(drop).map_err(|error| error.to_string()),
                ))
            }
            (Entry::Page(index), _) if PAGES[index].2 == MODE => {
                Task::perform(mode::switch(), Message::Done)
            }
            (Entry::Page(index), _) => {
                Task::perform(apps::open_page(PAGES[index].2), Message::Done)
            }
            (entry, _) => match self.app_of(entry) {
                Some(app) => Task::perform(apps::start(app.clone()), Message::Done),
                None => Task::done(Message::Done(Err("no app for this window".into()))),
            },
        }
    }

    /// Whether the selected entry can do this.
    fn offers(&self, act: Act) -> bool {
        match self.found.get(self.selected) {
            None => false,
            Some(&entry @ Entry::Window(_)) => {
                act != Act::NewWindow || self.app_of(entry).is_some()
            }
            Some(Entry::App(_)) => matches!(act, Act::Open | Act::NewWindow),
            Some(Entry::Page(_)) => act == Act::Open,
            Some(Entry::Clip(_)) => matches!(act, Act::Open | Act::Close),
        }
    }

    fn app_of(&self, entry: Entry) -> Option<&Registered> {
        match entry {
            Entry::App(index) => self.apps.get(index),
            Entry::Window(index) => app_for(&self.windows[index], &self.apps),
            Entry::Page(_) | Entry::Clip(_) => None,
        }
    }

    /// The app's most recently used window.
    fn window_of(&self, app: usize) -> Option<&OpenWindow> {
        let id = &self.apps[app].id;
        self.windows
            .iter()
            .filter(|window| window.app_id.eq_ignore_ascii_case(id))
            .max_by_key(|window| window.recency)
    }

    fn view(&self) -> Element<'_, Message> {
        let search = row![
            ui::symbol(ui::SEARCH_ICON, 22, ui::MUTED),
            text_input(
                if self.clips.is_some() {
                    "Search copied text"
                } else {
                    "Search windows, apps and settings"
                },
                &self.query,
            )
            .id(SEARCH)
            .on_input(Message::Search)
            .size(21)
            .padding(0)
            .style(|_, _| text_input::Style {
                background: Color::TRANSPARENT.into(),
                border: Border::default(),
                icon: ui::MUTED,
                placeholder: ui::INACTIVE,
                value: ui::FOCUS_TEXT,
                selection: Color::from_rgba8(179, 199, 230, 0.35),
            }),
        ]
        .spacing(13)
        .align_y(iced::Alignment::Center);
        let art = self.found.get(self.selected).and_then(|&entry| {
            let (key, grid, tint) = match entry {
                Entry::Page(index) => {
                    let grid = dots::Grid::from_svg(page_icon(index), 26)?;
                    return Some(ui::picture(dots::icon(PAGES[index].0, &grid, 230, None)));
                }
                _ => {
                    let app = self.app_of(entry)?;
                    let grid = app_art::get(app.icon.as_deref()).grid?;
                    (app.id.as_str(), grid, app.color)
                }
            };
            Some(ui::picture(dots::icon(key, &grid, 250, tint)))
        });
        let side: Element<_> = match (&self.clips, self.found.get(self.selected)) {
            (Some(clips), Some(&Entry::Clip(index))) => container(
                text(ui::shorten(&clips[index], 1200))
                    .size(14)
                    .color(ui::TEXT)
                    .wrapping(text::Wrapping::WordOrGlyph),
            )
            .padding([16, 18])
            .width(Fill)
            .height(Fill)
            .clip(true)
            .into(),
            _ => container(column![].extend(art)).center(Fill).into(),
        };
        let body = row![
            container(self.list()).width(LIST_WIDTH).height(LIST_HEIGHT),
            line().width(1).height(LIST_HEIGHT),
            side,
        ]
        .height(LIST_HEIGHT);
        let panel = container(column![
            container(search).padding([0, 18]).center_y(58),
            line().width(Fill).height(1),
            body,
            line().width(Fill).height(1),
            container(self.footer()).padding([0, 12]).center_y(44),
        ])
        .width(WIDTH)
        .padding(1)
        .style(|_| ui::plate_style(16.0).background(ui::PANEL));
        mouse_area(container(opaque(panel)).center(Fill).style(|_| {
            container::Style::default().background(Color::from_rgba(0.0, 0.0, 0.0, 0.55))
        }))
        .on_press(Message::Dismiss)
        .into()
    }

    fn list(&self) -> Element<'_, Message> {
        if self.found.is_empty() {
            return container(
                text(if self.query.trim().is_empty() {
                    "Nothing copied yet.".to_owned()
                } else {
                    format!("Nothing matches “{}”.", self.query.trim())
                })
                .size(16)
                .color(ui::MUTED),
            )
            .padding(18)
            .into();
        }
        let mut rows = column![];
        let mut section = None;
        for (index, &entry) in self.found.iter().enumerate() {
            if section.replace(entry.section()) != Some(entry.section()) {
                rows = rows.push(
                    container(text(entry.section()).size(14).color(ui::INACTIVE))
                        .padding([0, 16])
                        .center_y(CAPTION),
                );
            }
            rows = rows.push(self.row(index, entry));
        }
        // Each search starts from its best match.
        let mut key = DefaultHasher::new();
        self.query.hash(&mut key);
        glide(
            rows,
            span(&self.found, self.selected),
            LIST_HEIGHT as f32,
            key.finish(),
        )
    }

    fn row(&self, index: usize, entry: Entry) -> Element<'_, Message> {
        let selected = index == self.selected;
        let icon = match entry {
            Entry::Page(page) => ui::symbol(page_icon(page), 20, ui::MUTED),
            Entry::Clip(_) => ui::symbol(include_bytes!("icons/clip.svg"), 20, ui::MUTED),
            _ => {
                let icon = self.app_of(entry).and_then(|app| app.icon.as_deref());
                ui::app_icon(app_art::get(icon).graphic, 22)
            }
        };
        let line;
        let (label, note, open) = match entry {
            Entry::Clip(clip) => {
                let clips = self.clips.as_deref().unwrap_or_default();
                line = first_line(&clips[clip]);
                (line.as_str(), String::new(), false)
            }
            Entry::Window(window) => {
                let window = &self.windows[window];
                let app = self.app_of(entry).map_or(&*window.app_id, |app| &app.name);
                let place = match &window.place {
                    Place::Here => "here".to_owned(),
                    Place::Workspace(name) => format!("workspace {name}"),
                    Place::Elsewhere(output) => format!("on {output}"),
                };
                (window.title.as_str(), format!("{app}, {place}"), true)
            }
            Entry::App(app) => (
                self.apps[app].name.as_str(),
                String::new(),
                self.window_of(app).is_some(),
            ),
            Entry::Page(page) => (PAGES[page].0, PAGES[page].1.to_owned(), false),
        };
        let label = row![
            icon,
            text(ui::shorten(label, if note.is_empty() { 52 } else { 34 }))
                .size(16)
                .color(ui::control_text(selected))
                .wrapping(text::Wrapping::None)
        ]
        .spacing(13)
        .align_y(iced::Alignment::Center);
        let content = row![
            container(ui::plated_by(label.into(), selected, 5))
                .width(Fill)
                .clip(true),
            text(ui::shorten(&note, 26))
                .size(14)
                .color(ui::MUTED)
                .wrapping(text::Wrapping::None),
        ]
        .extend(open.then(|| ui::mark(ui::SYSTEM)))
        .spacing(12)
        .align_y(iced::Alignment::Center);
        let control = button(container(content).center_y(Fill))
            .width(Fill)
            .height(Fill)
            .padding([0, 12])
            .on_press(Message::Pick(index))
            .style(move |_, status| ui::control_style(selected, status));
        mouse_area(ui::focus_row(control.into(), selected, ROW, 280))
            .on_right_press(Message::Select(index))
            .into()
    }

    fn footer(&self) -> Element<'_, Message> {
        if let Some(error) = &self.error {
            return row![ui::mark(ui::FAILED), text(error).size(14).color(ui::TEXT)]
                .spacing(10)
                .padding([0, 6])
                .align_y(iced::Alignment::Center)
                .into();
        }
        let open = match self.found.get(self.selected) {
            Some(Entry::Window(_)) => "Switch to it",
            Some(&Entry::App(app)) if self.window_of(app).is_some() => "Switch to it",
            Some(Entry::Clip(_)) => "Copy it",
            Some(&Entry::Page(page)) if [LOCK, SLEEP, LOG_OUT, MODE].contains(&PAGES[page].2) => {
                "Do it"
            }
            _ => "Open",
        };
        let close = if self.clips.is_some() {
            "Remove it"
        } else {
            "Close it"
        };
        let hints = [
            (Act::Open, "Enter", open),
            (Act::NewWindow, "Shift Enter", "New window"),
            (Act::BringHere, "Ctrl Enter", "Bring here"),
            (Act::Close, "Ctrl W", close),
        ]
        .into_iter()
        .filter(|(act, ..)| self.offers(*act))
        .map(|(act, key, label)| {
            let key = container(text(key).size(12).color(ui::MUTED))
                .padding([1, 6])
                .style(|_| {
                    container::Style::default().border(
                        Border::default()
                            .rounded(5)
                            .width(1)
                            .color(Color::from_rgba(1.0, 1.0, 1.0, 0.13)),
                    )
                });
            button(
                row![key, text(label).size(14)]
                    .spacing(7)
                    .align_y(iced::Alignment::Center),
            )
            .padding([5, 7])
            .on_press(Message::Act(act))
            .style(|_, status| ui::control_style(false, status))
            .into()
        });
        row(hints).spacing(6).into()
    }
}

fn line<'a>() -> container::Container<'a, Message> {
    container(Space::new()).style(|_| container::Style::default().background(ui::HAIRLINE))
}

fn page_icon(page: usize) -> &'static [u8] {
    match PAGES[page].2 {
        "network" => include_bytes!("icons/network.svg"),
        "bluetooth" => include_bytes!("icons/bluetooth.svg"),
        "display" => include_bytes!("icons/display.svg"),
        "audio" => include_bytes!("icons/audio.svg"),
        "update" => include_bytes!("icons/update.svg"),
        "input" => include_bytes!("icons/input.svg"),
        "default-apps" => include_bytes!("icons/apps.svg"),
        LOCK | "idle-times" => include_bytes!("icons/lock.svg"),
        SLEEP => include_bytes!("icons/sleep.svg"),
        LOG_OUT => include_bytes!("icons/log-out.svg"),
        MODE => include_bytes!("icons/tv.svg"),
        _ => include_bytes!("icons/power.svg"),
    }
}

fn app_for<'a>(window: &OpenWindow, apps: &'a [Registered]) -> Option<&'a Registered> {
    apps.iter()
        .find(|app| app.id.eq_ignore_ascii_case(&window.app_id))
}

fn first_line(text: &str) -> String {
    let line = text.lines().find(|line| !line.trim().is_empty());
    line.unwrap_or_default().trim().replace('\t', " ")
}

/// Newest first, whatever matches best, since copies are looked for by age.
fn find_clips(query: &str, clips: &[String]) -> Vec<Entry> {
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    (0..clips.len())
        .filter(|index| rank(&words, &[&clips[*index]]).is_some())
        .map(Entry::Clip)
        .collect()
}

/// What matches, best first within each section. No query lists windows and apps.
fn find(query: &str, windows: &[OpenWindow], apps: &[Registered]) -> Vec<Entry> {
    let query = query.to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let mut found = Vec::new();
    let mut section = |entries: Vec<(Option<u8>, Entry)>| {
        let mut entries: Vec<_> = entries
            .into_iter()
            .filter_map(|(rank, entry)| Some((rank?, entry)))
            .collect();
        entries.sort_by_key(|(rank, _)| *rank);
        found.extend(entries.into_iter().map(|(_, entry)| entry));
    };
    let ranked = windows.iter().enumerate().map(|(index, window)| {
        let app = app_for(window, apps).map_or(&*window.app_id, |app| &app.name);
        (rank(&words, &[&window.title, app]), Entry::Window(index))
    });
    section(ranked.collect());
    let ranked = apps
        .iter()
        .enumerate()
        .map(|(index, app)| (rank(&words, &[&app.name]), Entry::App(index)));
    section(ranked.collect());
    if !words.is_empty() {
        let ranked = PAGES
            .iter()
            .enumerate()
            .filter(|(_, page)| page.2 != MODE || mode::other().is_some())
            .map(|(index, page)| (rank(&words, &[page.0, page.1]), Entry::Page(index)));
        section(ranked.collect());
    }
    found
}

/// Every word must appear in a field. Starts of names beat starts of words,
/// which beat the middle of one.
fn rank(words: &[&str], fields: &[&str]) -> Option<u8> {
    let fields: Vec<_> = fields.iter().map(|field| field.to_lowercase()).collect();
    words.iter().try_fold(0, |worst, word| {
        let best = fields
            .iter()
            .flat_map(|field| field.match_indices(word).map(move |(at, _)| (field, at)))
            .map(|(field, at)| match field[..at].chars().next_back() {
                None => 0,
                Some(before) if !before.is_alphanumeric() => 1,
                Some(_) => 2,
            })
            .min()?;
        Some(worst.max(best))
    })
}

/// Where an entry is in the list, with its section's caption if it comes first.
fn span(found: &[Entry], selected: usize) -> Range<f32> {
    let mut section = None;
    let mut end = 0;
    let mut span = 0..0;
    for entry in found.iter().take(selected + 1) {
        let caption = u32::from(section.replace(entry.section()) != Some(entry.section()));
        span = end..end + ROW + caption * CAPTION;
        end = span.end;
    }
    span.start as f32..span.end as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(id: u64, app_id: &str, title: &str) -> OpenWindow {
        OpenWindow {
            id,
            app_id: app_id.into(),
            title: title.into(),
            place: Place::Here,
            recency: id,
        }
    }

    fn launcher(windows: Vec<OpenWindow>, apps: &[&str]) -> Launcher {
        let apps = apps.iter().map(|id| Registered::fixture(id)).collect();
        let mut launcher = Launcher::new(apps);
        launcher.show_windows(Ok(windows));
        launcher
    }

    #[test]
    fn an_empty_search_lists_windows_then_apps() {
        let launcher = launcher(vec![window(1, "Files", "design")], &["Files", "Firefox"]);
        assert_eq!(
            launcher.found,
            [Entry::Window(0), Entry::App(0), Entry::App(1)]
        );
    }

    #[test]
    fn search_ranks_starts_first_and_needs_every_word() {
        let apps: Vec<_> = ["Profiler", "Text Files", "Files"]
            .map(Registered::fixture)
            .into();
        assert_eq!(
            find("FIL", &[], &apps),
            [Entry::App(2), Entry::App(1), Entry::App(0)]
        );
        assert_eq!(find("files te", &[], &apps), [Entry::App(1)]);
        assert_eq!(find("wi-fi", &[], &apps), [Entry::Page(0)]);
        assert!(find("nothing", &[], &apps).is_empty());
    }

    #[test]
    fn copied_text_keeps_its_order() {
        let clips = ["an apple", "\n  pear\tpie", "apple"].map(str::to_owned);
        assert_eq!(
            find_clips("apple", &clips),
            [Entry::Clip(0), Entry::Clip(2)]
        );
        assert_eq!(first_line(&clips[1]), "pear pie");
    }

    #[test]
    fn a_window_is_found_by_its_app_too() {
        let apps = [Registered::fixture("Firefox")];
        let windows = [window(1, "firefox", "Release notes")];
        assert_eq!(find("firefox notes", &windows, &apps), [Entry::Window(0)]);
    }

    #[test]
    fn an_entry_is_found_below_its_captions() {
        let mut launcher = launcher(vec![window(1, "x", "y")], &["one", "two"]);
        let _ = launcher.update(Message::Move(100));
        assert_eq!(launcher.selected, 2);
        let (row, caption) = (ROW as f32, CAPTION as f32);
        assert_eq!(span(&launcher.found, 0), 0.0..row + caption);
        assert_eq!(
            span(&launcher.found, 1),
            row + caption..2.0 * (row + caption)
        );
        assert_eq!(
            span(&launcher.found, 2),
            2.0 * (row + caption)..3.0 * row + 2.0 * caption
        );
    }

    #[test]
    fn entries_offer_only_what_they_can_do() {
        let mut launcher = launcher(vec![window(1, "unknown", "a")], &["Files"]);
        assert!(launcher.offers(Act::Close) && !launcher.offers(Act::NewWindow));
        launcher.select(1);
        assert!(launcher.offers(Act::NewWindow) && !launcher.offers(Act::BringHere));
        let _ = launcher.update(Message::Search("zzz".into()));
        assert!(!launcher.offers(Act::Open));
        let _ = launcher.update(Message::Act(Act::Open));
        assert!(!launcher.busy);
    }
}
