mod admin;
mod apps;
mod bar;
mod clips;
mod config;
mod curtain;
mod device;
mod dots;
mod glide;
mod keys;
mod launcher;
mod lock;
mod mode;
mod overlay;
mod remote;
mod session;
mod settings;
mod setup;
mod status;
mod tray;
mod ui;
mod waiting;
mod wifi_form;

use std::time::{Duration, Instant};

use chrono::{Local, NaiveTime};
use iced::keyboard::{
    self, Key,
    key::{Code, Named, NativeCode, Physical},
};
use iced::{Element, Event, Subscription, Task, Theme, event, mouse, time, window};

use iced_layershell::reexport::{Anchor, KeyboardInteractivity, Layer};
use iced_layershell::settings::{LayerShellSettings, Settings, StartMode};
use iced_layershell::to_layer_message;
use ui::{Action, AppCommand, AppRequest, Category, DeviceRequest, DeviceView, Input, Navigation};

const SELECT_HOLD: Duration = Duration::from_millis(550);
const APP_BUSY: &str = "An app action is already in progress. Try again.";
const SHIMMER_FRAME: Duration = Duration::from_millis(60);
const PAGE_ROWS: i32 = 5;
/// How far a touchpad scrolls to move one row.
const SCROLL_ROW: f32 = 40.0;
const DISPLAY_CONFIRM: Duration = Duration::from_secs(15);

struct Tivi {
    clock: String,
    navigation: Navigation,
    status_icons: Vec<tray::Icon>,
    apps: apps::Apps,
    scanning_apps: bool,
    pending_action: bool,
    launch_grace: Vec<(String, Instant)>,
    app_error: Option<&'static str>,
    focus: apps::Focus,
    focusing_home: bool,
    queued_home_focus: Option<apps::FocusRequest>,
    select_hold: Option<SelectHold>,
    select_nonce: u64,
    audio: Option<device::AudioState>,
    audio_checked: bool,
    power: device::PowerState,
    checking_device: bool,
    device_epoch: u64,
    device_busy: bool,
    device_error: Option<&'static str>,
    settings_page: Option<settings::Page>,
    settings_rows: Vec<settings::Row>,
    settings_epoch: u64,
    settings_poll: Option<u64>,
    settings_busy: bool,
    settings_waiting_refresh: bool,
    settings_error: Option<String>,
    settings_read_error: Option<String>,
    settings_read: bool,
    /// Looking for networks or devices, so more rows may come.
    settings_scanning: bool,
    update_status: Option<String>,
    display_preview: Option<(settings::Preview, Instant)>,
    display_applying: bool,
    display_revert_after_apply: bool,
    display_reverting: bool,
    close_requested: Option<window::Id>,
    wifi: Option<WifiSetup>,
    wifi_visit: u64,
    window: Option<window::Id>,
    /// Each window with the scale of its display.
    scales: Vec<(window::Id, f32)>,
    /// Opened at one page, so leaving it closes the window.
    page_only: bool,
    /// Lies behind the windows, so its pages open in windows of their own.
    desktop: bool,
    /// Part of a row that a touchpad has scrolled so far.
    scrolled: f32,
    in_front: bool,
    began: Instant,
}

struct WifiSetup {
    id: String,
    form: wifi_form::Form,
    busy: bool,
    dismiss_on_finish: bool,
    error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectKey {
    Enter,
    Space,
    Remote(Physical),
}

struct SelectHold {
    key: SelectKey,
    nonce: u64,
    target: String,
    started: Instant,
}

#[to_layer_message(multi)]
#[derive(Debug, Clone)]
enum Message {
    Tick,
    Opened(window::Id),
    Scale(window::Id, f32),
    CloseRequested(window::Id),
    Home,
    HomeFocused(Result<(), String>),
    Remote(Input),
    Escape,
    Scrolled(f32),
    AppMenu(String),
    SelectDown(SelectKey),
    SelectUp(SelectKey),
    SelectElapsed(u64),
    CancelSelect,
    Clicked(Action),
    StatusIcons(Vec<tray::Icon>),
    AppsScanned(apps::Apps),
    AppSelected(String),
    AppActionFinished(AppRequest, Result<bool, String>),
    AudioChecked(u64, Result<device::AudioState, String>),
    PowerChecked(u64, Result<device::PowerState, String>),
    AudioFinished(Result<device::AudioState, String>),
    PowerFinished(Result<(), String>),
    SettingsSelected(String),
    SettingsChecked(u64, Result<Vec<settings::Row>, String>),
    SettingsFinished(
        settings::Page,
        Result<settings::Outcome, settings::ActionError>,
    ),
    DisplayExpired(Instant),
    DisplayReverted(Result<(), settings::RevertError>),
    WifiInput(u64, wifi_form::Input),
    WifiFinished(u64, Result<(), settings::JoinError>),
    InFront(bool),
    PageOpened(Result<(), String>),
    Shimmer,
}

fn main() {
    let arguments: Vec<_> = std::env::args().skip(1).collect();
    let result = match arguments.first().map(String::as_str) {
        None => home(None),
        Some("overlay") => overlay::run(),
        // Their services start either way; the flags decide.
        Some(part @ ("bar" | "desktop" | "idle" | "admin" | "clipboard-watch"))
            if !match part {
                "bar" => config::flags().bar,
                "desktop" => config::flags().desktop,
                "idle" => config::flags().idle_lock,
                "admin" => config::flags().admin_prompts,
                _ => config::flags().clipboard_history,
            } =>
        {
            println!("tivi: the {part} flag is off");
            Ok(())
        }
        Some("bar") => bar::run(),
        Some("desktop") => desktop(),
        Some("idle") => session::run(),
        Some("lock") => lock::run(),
        Some("admin") => admin::run(),
        Some("admin-prompt") => admin::prompt(),
        Some("clipboard-watch") => clips::watch(),
        Some("clipboard-keep") => clips::keep(),
        Some("clipboard") => launcher::run(true),
        Some(panel @ ("controls" | "notifications")) => bar::show(panel),
        Some("setup") => setup::run(&arguments[1..]),
        Some("mode") => mode::run(&arguments[1..]),
        // Shows the Tivi that is running, or becomes it.
        Some("open") if config::flags().summoned => launcher::run(false),
        Some("open") if remote::show_home() => Ok(()),
        Some("open") => home(None),
        Some(word) if page(word).is_some() => home(page(word)),
        Some("volume" | "mic" | "brightness" | "media") => {
            let words: Vec<_> = arguments.iter().map(String::as_str).collect();
            keys::run(&words).unwrap_or_else(|| {
                Err("usage: tivi volume up|down|mute, mic mute, brightness up|down, or media play|next|previous|stop".into())
            })
        }
        Some("--version") => {
            println!("tivi {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(_) => Err("usage: tivi [open | clipboard | controls | notifications | admin | lock | idle | desktop | bar | overlay | setup | mode | settings | network | bluetooth | display | audio | update | power | --version]".into()),
    };
    if let Err(error) = result {
        eprintln!("tivi: {error}");
        std::process::exit(1);
    }
}

/// The page that opens in its own window for this word.
fn page(word: &str) -> Option<Action> {
    Some(match word {
        "network" => Action::Open(Category::Network),
        "bluetooth" => Action::Open(Category::Bluetooth),
        "display" => Action::Open(Category::Display),
        "audio" => Action::Open(Category::Audio),
        "update" => Action::Open(Category::Update),
        "input" => Action::Open(Category::Input),
        "default-apps" => Action::Open(Category::DefaultApps),
        "idle-times" => Action::Open(Category::Lock),
        "power" => Action::Power,
        "settings" => Action::Settings,
        _ => return None,
    })
}

fn home(page: Option<Action>) -> Result<(), Box<dyn std::error::Error>> {
    let mut settings = window::Settings {
        decorations: false,
        ..Default::default()
    };
    settings.platform_specific.application_id = "tivi".into();
    iced::application(move || Tivi::open_at(page), Tivi::update, Tivi::view_window)
        .window(settings)
        .title("tivi")
        .theme(Theme::Dark)
        .exit_on_close_request(false)
        .subscription(Tivi::subscription)
        .run()?;
    Ok(())
}

/// Home as the desktop of every display.
fn desktop() -> Result<(), Box<dyn std::error::Error>> {
    iced_layershell::daemon(
        || {
            let tivi = Tivi {
                desktop: true,
                in_front: false,
                navigation: if config::flags().bar {
                    Navigation::apps_only()
                } else {
                    Navigation::default()
                },
                ..Tivi::new()
            };
            // The first look at the apps, without waiting for the clock.
            (tivi, Task::done(Message::Tick))
        },
        || "tivi-desktop".to_owned(),
        Tivi::update,
        Tivi::view_on,
    )
    .theme(|_: &Tivi, _| Theme::Dark)
    .subscription(Tivi::subscription)
    .settings(Settings {
        layer_settings: LayerShellSettings {
            anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            layer: Layer::Background,
            exclusive_zone: 0,
            // Zero stretches between the anchors.
            size: Some((0, 0)),
            // Niri honours this down here only while a workspace has no windows.
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            start_mode: StartMode::AllScreens,
            ..Default::default()
        },
        ..Default::default()
    })
    .run()?;
    Ok(())
}

impl Tivi {
    fn open_at(page: Option<Action>) -> (Self, Task<Message>) {
        let mut tivi = Self::new();
        tivi.navigation.other_mode = mode::other();
        let Some(page) = page else {
            return (tivi, Task::done(Message::Tick));
        };
        let settings = match page {
            Action::Open(_) => tivi.update(Message::Clicked(Action::Settings)),
            _ => Task::none(),
        };
        let opened = tivi.update(Message::Clicked(page));
        tivi.page_only = true;
        (tivi, Task::batch([settings, opened]))
    }

    fn new() -> Self {
        Self {
            clock: local_time(),
            navigation: Navigation::default(),
            status_icons: Vec::new(),
            apps: apps::Apps::default(),
            scanning_apps: false,
            pending_action: false,
            launch_grace: Vec::new(),
            app_error: None,
            focus: apps::Focus::default(),
            focusing_home: false,
            queued_home_focus: None,
            select_hold: None,
            select_nonce: 0,
            audio: None,
            audio_checked: false,
            power: device::PowerState::default(),
            checking_device: false,
            device_epoch: 0,
            device_busy: false,
            device_error: None,
            settings_page: None,
            settings_rows: Vec::new(),
            settings_epoch: 0,
            settings_poll: None,
            settings_busy: false,
            settings_waiting_refresh: false,
            settings_error: None,
            settings_read_error: None,
            settings_read: false,
            settings_scanning: false,
            update_status: None,
            display_preview: None,
            display_applying: false,
            display_revert_after_apply: false,
            display_reverting: false,
            close_requested: None,
            wifi: None,
            wifi_visit: 0,
            window: None,
            scales: Vec::new(),
            page_only: false,
            desktop: false,
            scrolled: 0.0,
            in_front: true,
            began: Instant::now(),
        }
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        if (self.close_requested.is_some() || self.wifi.is_some())
            && matches!(
                message,
                Message::Remote(_)
                    | Message::Escape
                    | Message::Scrolled(_)
                    | Message::AppMenu(_)
                    | Message::SelectDown(_)
                    | Message::SelectUp(_)
                    | Message::SelectElapsed(_)
                    | Message::Clicked(_)
                    | Message::AppSelected(_)
                    | Message::SettingsSelected(_)
            )
        {
            return Task::none();
        }
        match message {
            Message::Opened(id) => {
                self.window = Some(id);
                let scale = window::scale_factor(id).map(move |scale| Message::Scale(id, scale));
                if config::flags().fullscreen_home {
                    return Task::batch([window::set_mode(id, window::Mode::Fullscreen), scale]);
                }
                return scale;
            }
            Message::Scale(id, scale) => {
                self.scales.retain(|(known, _)| *known != id);
                self.scales.push((id, scale));
            }
            Message::CloseRequested(id) => {
                self.close_requested = Some(id);
                if self.wifi.as_ref().is_some_and(|setup| !setup.busy) {
                    self.wifi = None;
                }
                return self.finish_close();
            }
            Message::InFront(in_front) => {
                self.in_front = in_front;
                if self.desktop && in_front {
                    return self.update(Message::Tick);
                }
            }
            Message::Shimmer => dots::set_glint(self.began.elapsed()),
            Message::Home => return self.go_home(),
            Message::HomeFocused(result) => {
                self.focusing_home = false;
                if let Err(error) = result {
                    eprintln!("tivi: could not focus Home: {error}");
                }
                if let Some(request) = self.queued_home_focus.take()
                    && self.close_requested.is_none()
                {
                    return self.focus_home(request);
                }
            }
            Message::WifiInput(visit, input) => return self.wifi_input(visit, input),
            Message::WifiFinished(visit, result) => return self.wifi_finished(visit, result),
            Message::Tick => {
                if self.close_requested.is_some() {
                    return self.finish_close();
                }
                self.clock = local_time();
                if self.desktop && !self.in_front && !self.apps.registered.is_empty() {
                    // It looks again as soon as it is back in use.
                    return Task::none();
                }
                // The scale can change, and is not always right at first.
                let scales = self.scales.iter().map(|&(id, _)| {
                    window::scale_factor(id).map(move |scale| Message::Scale(id, scale))
                });
                let scales = Task::batch(scales);
                return Task::batch([
                    self.scan_apps(),
                    self.refresh_device(),
                    self.refresh_settings(),
                    scales,
                ]);
            }
            Message::Remote(input) => {
                self.select_hold = None;
                return self.navigate(input);
            }
            Message::Escape => {
                if !self.desktop && config::flags().summoned && self.navigation.at_rest() {
                    return self.dismiss();
                }
                return self.update(Message::Remote(Input::Back));
            }
            Message::Scrolled(rows) => {
                self.scrolled += rows;
                let whole = self.scrolled.trunc();
                self.scrolled -= whole;
                if whole != 0.0 {
                    return self.update(Message::Remote(Input::Scroll(whole as i32)));
                }
            }
            Message::AppMenu(id) => {
                self.select_hold = None;
                self.navigation.show_app_menu(id, &self.apps);
            }
            Message::SelectDown(key) => return self.select_down(key),
            Message::SelectUp(key) => return self.select_up(key),
            Message::SelectElapsed(nonce) => self.select_elapsed(nonce),
            Message::CancelSelect => self.select_hold = None,
            Message::Clicked(action) => {
                self.select_hold = None;
                let previous = self.device_page();
                self.navigation.activate(action);
                return self.after_navigation(previous);
            }
            Message::StatusIcons(icons) => self.status_icons = icons,
            Message::AppsScanned(mut apps) => {
                self.scanning_apps = false;
                if let Some(error) = &apps.windows_error {
                    if Some(error) != self.apps.windows_error.as_ref() {
                        eprintln!("tivi: app status unavailable: {error}");
                    }
                    apps.running = std::mem::take(&mut self.apps.running);
                }
                self.apps = apps;
                self.navigation.reconcile(&self.apps);
            }
            Message::AppSelected(id) => {
                self.select_hold = None;
                if let Some(request) = self.navigation.select_app(id, &self.apps) {
                    return self.app_action(request);
                }
            }
            Message::AppActionFinished(request, result) => {
                self.pending_action = false;
                match result {
                    Ok(_)
                        if !self.desktop
                            && config::flags().summoned
                            && request.command == AppCommand::Open =>
                    {
                        return self.dismiss();
                    }
                    Ok(started) => {
                        if started || request.command != AppCommand::Open {
                            self.launch_grace.retain(|(id, _)| *id != request.id);
                        }
                        if started {
                            self.launch_grace
                                .push((request.id, Instant::now() + Duration::from_secs(3)));
                        }
                        return self.scan_apps();
                    }
                    Err(error) => {
                        eprintln!("tivi: app action failed: {error}");
                        self.app_error = Some(match request.command {
                            AppCommand::Open => "Couldn’t open this app.",
                            AppCommand::Close => "Couldn’t close this app.",
                            AppCommand::Relaunch => "Couldn’t relaunch this app.",
                        });
                    }
                }
            }
            Message::AudioChecked(epoch, result) => {
                self.checking_device = false;
                self.audio_checked = true;
                if epoch == self.device_epoch {
                    self.audio = result.ok();
                    self.sync_device_navigation();
                }
            }
            Message::PowerChecked(epoch, result) => {
                self.checking_device = false;
                if epoch == self.device_epoch {
                    self.power = result.unwrap_or_default();
                    self.sync_device_navigation();
                }
            }
            Message::AudioFinished(result) => {
                self.device_busy = false;
                match result {
                    Ok(audio) => self.audio = Some(audio),
                    Err(error) => {
                        eprintln!("tivi: audio action failed: {error}");
                        self.device_error = Some("Couldn’t change the audio setting.");
                    }
                }
                self.sync_device_navigation();
            }
            Message::PowerFinished(result) => {
                self.device_busy = false;
                if let Err(error) = result {
                    eprintln!("tivi: power action failed: {error}");
                    self.device_error = Some("Couldn’t confirm the power request.");
                }
                return self.refresh_device();
            }
            Message::SettingsSelected(selection) => {
                self.select_hold = None;
                let previous = self.device_page();
                self.navigation.select_settings(&selection);
                return self.after_navigation(previous);
            }
            Message::SettingsChecked(epoch, result) => {
                if self.settings_poll == Some(epoch) {
                    self.settings_poll = None;
                    if self.settings_epoch == epoch {
                        self.settings_waiting_refresh = false;
                        self.settings_read = true;
                        match result {
                            Ok(rows) => {
                                self.settings_rows = rows;
                                self.settings_read_error = None;
                            }
                            Err(error) => {
                                self.settings_rows.clear();
                                self.settings_read_error = Some(error);
                            }
                        }
                        self.sync_settings_navigation();
                    }
                }
            }
            Message::SettingsFinished(page, result) => {
                self.settings_busy = false;
                self.display_applying = false;
                let revert_after_apply = std::mem::take(&mut self.display_revert_after_apply);
                self.settings_waiting_refresh =
                    page != settings::Page::Update && self.settings_page == Some(page);
                match result {
                    Ok(settings::Outcome::Changed) => {}
                    Ok(settings::Outcome::Display(preview)) => {
                        let deadline = Instant::now() + DISPLAY_CONFIRM;
                        self.display_preview = Some((preview, deadline));
                        if self.close_requested.is_some() {
                            return self.finish_close();
                        }
                        if revert_after_apply {
                            return self.revert_display();
                        }
                        return Task::batch([
                            self.refresh_settings(),
                            Task::perform(
                                async move { tokio::time::sleep_until(deadline.into()).await },
                                move |()| Message::DisplayExpired(deadline),
                            ),
                        ]);
                    }
                    Ok(settings::Outcome::Update(status)) => self.update_status = Some(status),
                    Err(error) => {
                        if self.settings_page == Some(page) {
                            self.settings_error = Some(error.message);
                        }
                        if let Some(preview) = error.recovery {
                            self.display_preview = Some((*preview, Instant::now()));
                            return self.revert_display();
                        }
                    }
                }
                if self.close_requested.is_some() {
                    return self.finish_close();
                }
                return self.refresh_settings();
            }
            Message::DisplayExpired(deadline) => {
                if self
                    .display_preview
                    .as_ref()
                    .is_some_and(|(_, current)| *current == deadline)
                {
                    return self.revert_display();
                }
            }
            Message::DisplayReverted(result) => {
                self.settings_busy = false;
                self.display_reverting = false;
                match result {
                    Ok(()) => {
                        self.display_preview = None;
                        self.settings_error = None;
                    }
                    Err(settings::RevertError::NoLongerApplicable(error)) => {
                        self.display_preview = None;
                        self.settings_error = Some(error);
                    }
                    Err(settings::RevertError::Retry(error)) => {
                        self.settings_error = Some(error);
                        self.sync_settings_navigation();
                        return Task::none();
                    }
                }
                if self.close_requested.is_some() {
                    return self.finish_close();
                }
                return self.refresh_settings();
            }
            Message::PageOpened(Err(error)) => {
                eprintln!("tivi: could not open a page: {error}");
                self.app_error = Some("Couldn’t open this page.");
            }
            _ => {}
        }

        Task::none()
    }

    fn navigate(&mut self, input: Input) -> Task<Message> {
        let previous = self.device_page();
        if let Some(request) = self.navigation.input(input, &self.apps) {
            self.app_action(request)
        } else {
            self.after_navigation(previous)
        }
    }

    /// Puts a summoned Home away, finishing anything it has under way first.
    fn dismiss(&mut self) -> Task<Message> {
        self.window
            .map_or_else(Task::none, |id| self.update(Message::CloseRequested(id)))
    }

    fn go_home(&mut self) -> Task<Message> {
        if self.close_requested.is_some() {
            return Task::none();
        }
        self.select_hold = None;
        self.app_error = None;
        self.display_revert_after_apply |= self.display_applying;
        if let Some(setup) = self.wifi.as_mut().filter(|setup| setup.busy) {
            setup.dismiss_on_finish = true;
        } else {
            self.wifi = None;
        }
        let previous = self.device_page();
        self.navigation.go_home();
        let request = self.focus.request();
        let focus = if self.focusing_home {
            self.queued_home_focus = Some(request);
            Task::none()
        } else {
            self.focus_home(request)
        };
        Task::batch([
            self.refresh_settings(),
            self.after_device_navigation(previous),
            focus,
        ])
    }

    fn focus_home(&mut self, request: apps::FocusRequest) -> Task<Message> {
        self.focusing_home = true;
        Task::perform(apps::focus_home(request), Message::HomeFocused)
    }

    fn device_page(&self) -> (bool, bool) {
        (self.navigation.in_audio(), self.navigation.in_power())
    }

    fn sync_device_navigation(&mut self) {
        self.navigation
            .set_device_availability(self.audio.is_some(), &self.power);
    }

    fn refresh_device(&mut self) -> Task<Message> {
        if self.checking_device || self.device_busy {
            return Task::none();
        }
        let epoch = self.device_epoch;
        if self.navigation.in_audio() {
            self.checking_device = true;
            Task::perform(device::audio_state(), move |result| {
                Message::AudioChecked(epoch, result)
            })
        } else if self.navigation.in_power() {
            self.checking_device = true;
            Task::perform(device::power_state(), move |result| {
                Message::PowerChecked(epoch, result)
            })
        } else {
            self.device_error = None;
            Task::none()
        }
    }

    fn after_navigation(&mut self, previous: (bool, bool)) -> Task<Message> {
        if self.desktop
            && let Some(page) = self.navigation.leave_home()
        {
            self.app_error = None;
            return Task::perform(apps::open_page(page), Message::PageOpened);
        }
        if self.page_only && self.navigation.at_rest() {
            return self.dismiss();
        }
        let settings = if let Some(id) = self.navigation.take_settings_request() {
            self.settings_action(id)
        } else if self.settings_page != self.navigation.settings_page() {
            self.refresh_settings()
        } else {
            Task::none()
        };
        Task::batch([settings, self.after_device_navigation(previous)])
    }

    fn after_device_navigation(&mut self, previous: (bool, bool)) -> Task<Message> {
        let Some(request) = self.navigation.take_device_request() else {
            return if self.device_page() != previous {
                self.device_error = None;
                self.refresh_device()
            } else {
                Task::none()
            };
        };
        if self.device_busy {
            return Task::none();
        }
        self.device_busy = true;
        self.device_error = None;
        self.device_epoch = self.device_epoch.wrapping_add(1);
        match request {
            DeviceRequest::Audio(action) => {
                Task::perform(device::audio_action(action), Message::AudioFinished)
            }
            DeviceRequest::Power(action) => {
                Task::perform(device::power_action(action), Message::PowerFinished)
            }
            DeviceRequest::SwitchMode => Task::perform(mode::switch(), Message::PowerFinished),
        }
    }

    fn sync_settings_navigation(&mut self) {
        self.navigation.set_settings_rows(
            &self.settings_rows,
            self.settings_controls_locked(),
            self.display_preview.is_some() && self.settings_page == Some(settings::Page::Display),
        );
    }

    fn settings_controls_locked(&self) -> bool {
        self.settings_busy
            || self.settings_waiting_refresh
            || self
                .display_preview
                .as_ref()
                .is_some_and(|(_, deadline)| Instant::now() >= *deadline)
            || self.close_requested.is_some()
    }

    fn refresh_settings(&mut self) -> Task<Message> {
        let page = self.navigation.settings_page();
        if page != self.settings_page {
            self.settings_page = page;
            self.settings_epoch = self.settings_epoch.wrapping_add(1);
            self.settings_rows.clear();
            self.settings_waiting_refresh = false;
            self.settings_error = None;
            self.settings_read_error = None;
            self.settings_read = false;
            self.settings_scanning = false;
        }
        if let Some((_, deadline)) = self.display_preview.as_ref() {
            let now = Instant::now();
            if page != Some(settings::Page::Display) || *deadline <= now {
                return self.revert_display();
            }
            self.settings_waiting_refresh = false;
            self.settings_rows = vec![
                settings::Row::new(
                    "keep",
                    "Confirm display change",
                    "Keep changes",
                    format!("{} s", (*deadline - now).as_secs().saturating_add(1)),
                    true,
                ),
                settings::Row::new(
                    "revert",
                    "Confirm display change",
                    "Revert changes",
                    "",
                    true,
                ),
            ];
            self.sync_settings_navigation();
            return Task::none();
        }
        if page == Some(settings::Page::Update) {
            self.settings_rows = settings::update_rows(self.update_status.as_deref());
        }
        self.sync_settings_navigation();
        let Some(page) = page else {
            return Task::none();
        };
        if self.wifi.is_some()
            || self.settings_busy
            || self.settings_poll.is_some()
            || page == settings::Page::Update
            // Only Tivi changes these often, and reading them takes a while.
            || (page == settings::Page::DefaultApps
                && !self.settings_rows.is_empty()
                && !self.settings_waiting_refresh)
        {
            return Task::none();
        }
        let epoch = self.settings_epoch;
        self.settings_poll = Some(epoch);
        Task::perform(settings::rows(page), move |result| {
            Message::SettingsChecked(epoch, result)
        })
    }

    fn settings_action(&mut self, id: String) -> Task<Message> {
        let Some(page) = self.navigation.settings_page() else {
            return Task::none();
        };
        if self.settings_page != Some(page)
            || self.settings_controls_locked()
            || !self.settings_rows.iter().any(|row| row.permits(&id))
        {
            return Task::none();
        }
        self.settings_error = None;
        if page == settings::Page::Network
            && let Some(protected) = settings::wifi_setup_kind(&id)
            && let Some(row) = self.settings_rows.iter().find(|row| row.id == id)
        {
            self.wifi_visit = self.wifi_visit.wrapping_add(1);
            let mut form = wifi_form::Form::new(row.label.clone(), protected);
            if id.starts_with("join:personal:sae:") {
                form = form.with_sae();
            }
            self.wifi = Some(WifiSetup {
                id,
                form,
                busy: false,
                dismiss_on_finish: false,
                error: None,
            });
            return Task::none();
        }
        if let Some((_, deadline)) = self.display_preview.as_ref() {
            if id == "revert" || Instant::now() >= *deadline {
                return self.revert_display();
            }
            if id == "keep" {
                let Some((preview, _)) = self.display_preview.take() else {
                    return Task::none();
                };
                self.settings_rows.clear();
                self.settings_busy = true;
                self.settings_waiting_refresh = true;
                self.sync_settings_navigation();
                return Task::perform(settings::keep(preview), move |result| {
                    Message::SettingsFinished(page, result)
                });
            }
            return Task::none();
        }
        self.settings_busy = true;
        self.settings_scanning = id == "scan" || id.ends_with("/scan");
        self.display_applying = page == settings::Page::Display;
        self.settings_epoch = self.settings_epoch.wrapping_add(1);
        self.sync_settings_navigation();
        Task::perform(
            async move { settings::act(page, &id).await },
            move |result| Message::SettingsFinished(page, result),
        )
    }

    fn wifi_input(&mut self, visit: u64, input: wifi_form::Input) -> Task<Message> {
        if visit != self.wifi_visit || self.close_requested.is_some() {
            return Task::none();
        }
        let Some(setup) = self.wifi.as_mut().filter(|setup| !setup.busy) else {
            return Task::none();
        };
        match setup.form.update(input) {
            wifi_form::Outcome::None => Task::none(),
            wifi_form::Outcome::Cancel => {
                self.wifi = None;
                self.refresh_settings()
            }
            wifi_form::Outcome::Submit(password) => {
                setup.busy = true;
                setup.error = None;
                let id = setup.id.clone();
                Task::perform(
                    async move { settings::join_wifi(&id, &password).await },
                    move |result| Message::WifiFinished(visit, result),
                )
            }
        }
    }

    fn wifi_finished(
        &mut self,
        visit: u64,
        result: Result<(), settings::JoinError>,
    ) -> Task<Message> {
        if visit != self.wifi_visit {
            return Task::none();
        }
        let Some(setup) = self.wifi.as_mut().filter(|setup| setup.busy) else {
            return Task::none();
        };
        if self.close_requested.is_some() {
            self.wifi = None;
            return self.finish_close();
        }
        if setup.dismiss_on_finish {
            self.wifi = None;
            return self.refresh_settings();
        }
        match result {
            result @ (Ok(())
            | Err(
                settings::JoinError::Saved(_) | settings::JoinError::SaveUncertain(_),
            )) => {
                self.wifi = None;
                self.settings_error = match result {
                    Err(
                        settings::JoinError::Saved(message)
                        | settings::JoinError::SaveUncertain(message),
                    ) => Some(message),
                    _ => None,
                };
                self.settings_epoch = self.settings_epoch.wrapping_add(1);
                self.settings_waiting_refresh = true;
                self.refresh_settings()
            }
            Err(settings::JoinError::Trial(error)) => {
                setup.busy = false;
                setup.error = Some(error);
                Task::none()
            }
        }
    }

    fn revert_display(&mut self) -> Task<Message> {
        if self.display_reverting {
            return Task::none();
        }
        let Some((preview, deadline)) = self.display_preview.as_mut() else {
            return Task::none();
        };
        *deadline = Instant::now();
        let preview = preview.clone();
        self.display_reverting = true;
        self.settings_busy = true;
        self.settings_waiting_refresh = true;
        self.settings_rows.clear();
        self.sync_settings_navigation();
        Task::perform(settings::revert(preview), Message::DisplayReverted)
    }

    fn finish_close(&mut self) -> Task<Message> {
        if self.display_applying
            || self.display_reverting
            || self.wifi.as_ref().is_some_and(|setup| setup.busy)
        {
            return Task::none();
        }
        if self.display_preview.is_some() {
            return self.revert_display();
        }
        self.close_requested.map_or_else(Task::none, window::close)
    }

    fn select_down(&mut self, key: SelectKey) -> Task<Message> {
        if self.select_hold.is_some() {
            return Task::none();
        }
        let Some(target) = self.navigation.hold_target() else {
            return self.navigate(Input::Activate);
        };
        self.select_nonce = self.select_nonce.wrapping_add(1);
        let nonce = self.select_nonce;
        self.select_hold = Some(SelectHold {
            key,
            nonce,
            target: target.to_owned(),
            started: Instant::now(),
        });
        Task::perform(async { tokio::time::sleep(SELECT_HOLD).await }, move |()| {
            Message::SelectElapsed(nonce)
        })
    }

    fn select_up(&mut self, key: SelectKey) -> Task<Message> {
        let Some(press) = self.select_hold.take_if(|press| press.key == key) else {
            return Task::none();
        };
        if self.navigation.hold_target() != Some(&press.target) {
            return Task::none();
        }
        if press.started.elapsed() >= SELECT_HOLD {
            self.navigation.hold_select(&self.apps);
            Task::none()
        } else {
            self.navigate(Input::Activate)
        }
    }

    fn select_elapsed(&mut self, nonce: u64) {
        if let Some(press) = self.select_hold.take_if(|press| press.nonce == nonce)
            && self.navigation.hold_target() == Some(&press.target)
        {
            self.navigation.hold_select(&self.apps);
        }
    }

    fn scan_apps(&mut self) -> Task<Message> {
        if self.scanning_apps {
            return Task::none();
        }
        self.scanning_apps = true;
        Task::perform(apps::scan(), Message::AppsScanned)
    }

    fn app_action(&mut self, request: AppRequest) -> Task<Message> {
        if self.pending_action {
            self.app_error = Some(APP_BUSY);
            return Task::none();
        }
        self.app_error = None;
        let now = Instant::now();
        self.launch_grace.retain(|(_, until)| *until > now);
        let Some(app) = self.apps.registered.iter().find(|app| app.id == request.id) else {
            return Task::none();
        };
        let app = app.clone();
        let allow_launch = !self.launch_grace.iter().any(|(id, _)| *id == request.id);
        let command = request.command;
        self.pending_action = true;
        let finished = move |result| Message::AppActionFinished(request.clone(), result);
        match command {
            AppCommand::Open => Task::perform(
                apps::launch_or_focus(app, allow_launch, self.focus.request()),
                finished,
            ),
            AppCommand::Close => Task::perform(
                async move { apps::close(app).await.map(|()| false) },
                finished,
            ),
            AppCommand::Relaunch => {
                Task::perform(apps::relaunch(app, self.focus.request()), finished)
            }
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            // Covered by windows, the desktop only has its clock to keep.
            time::every(Duration::from_secs(if self.desktop && !self.in_front {
                5
            } else {
                1
            }))
            .map(|_| Message::Tick),
            window::open_events().map(Message::Opened),
            window::close_requests().map(Message::CloseRequested),
            if self.desktop || self.page_only {
                Subscription::none()
            } else {
                remote::subscription().map(|()| Message::Home)
            },
            if self.visible_wifi().is_some() {
                event::listen_with(wifi_key_event)
                    .with(self.wifi_visit)
                    .map(|(visit, input)| Message::WifiInput(visit, input))
            } else {
                event::listen_with(remote_event)
            },
            if self.desktop && config::flags().bar {
                Subscription::none()
            } else {
                tray::subscription().map(Message::StatusIcons)
            },
            event::listen_with(front_event),
            // Frames only run while an activity indicator shows.
            if self.in_front && self.working() {
                time::every(SHIMMER_FRAME).map(|_| Message::Shimmer)
            } else {
                Subscription::none()
            },
        ])
    }

    /// Whether the page in view says it is working or connecting.
    fn working(&self) -> bool {
        if let Some(setup) = self.visible_wifi() {
            return setup.busy;
        }
        if self.navigation.settings_page().is_some() {
            return self.settings_controls_locked();
        }
        self.device_busy && (self.navigation.in_audio() || self.navigation.in_power())
    }

    fn visible_wifi(&self) -> Option<&WifiSetup> {
        self.wifi.as_ref().filter(|setup| !setup.dismiss_on_finish)
    }

    fn view_window(&self) -> Element<'_, Message> {
        match self.window {
            Some(id) => self.view_on(id),
            None => self.view(),
        }
    }

    fn view_on(&self, id: window::Id) -> Element<'_, Message> {
        if let Some((_, scale)) = self.scales.iter().find(|(known, _)| *known == id) {
            dots::set_scale(*scale);
        }
        self.view()
    }

    fn view(&self) -> Element<'_, Message> {
        if let Some(setup) = self.visible_wifi() {
            let visit = self.wifi_visit;
            return setup
                .form
                .view(setup.busy, setup.error.as_deref())
                .map(move |input| Message::WifiInput(visit, input));
        }
        let view = ui::view(
            &self.clock,
            &self.navigation,
            &self.status_icons,
            &self.apps,
            self.app_error,
            DeviceView {
                audio: self.audio.as_ref(),
                audio_waiting: self.audio.is_none() && !self.audio_checked,
                power: &self.power,
                busy: self.device_busy,
                error: self.device_error,
                settings_rows: &self.settings_rows,
                settings_busy: self.settings_controls_locked(),
                settings_waiting: self.settings_read_error.is_none()
                    && (!self.settings_read || self.settings_controls_locked()),
                settings_scanning: self.settings_scanning && self.settings_controls_locked(),
                settings_error: self
                    .settings_error
                    .as_deref()
                    .or(self.settings_read_error.as_deref()),
                display_preview: self.display_preview.is_some(),
            },
        );
        if self.desktop {
            ui::on_desktop(view)
        } else {
            view
        }
    }
}

fn front_event(event: Event, _: event::Status, _: window::Id) -> Option<Message> {
    match event {
        Event::Window(window::Event::Focused) => Some(Message::InFront(true)),
        Event::Window(window::Event::Unfocused) => Some(Message::InFront(false)),
        _ => None,
    }
}

fn wifi_key_event(event: Event, status: event::Status, _: window::Id) -> Option<wifi_form::Input> {
    use wifi_form::Input::*;
    let (
        event::Status::Ignored,
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            physical_key,
            text,
            modifiers,
            repeat,
            ..
        }),
    ) = (status, event)
    else {
        return None;
    };
    if matches!(
        select_key(&key, physical_key),
        Some(SelectKey::Enter | SelectKey::Remote(_))
    ) {
        return (!repeat).then_some(Select);
    }
    match key.as_ref() {
        Key::Named(Named::ArrowLeft) => Some(Left),
        Key::Named(Named::ArrowRight) => Some(Right),
        Key::Named(Named::ArrowUp) => Some(Up),
        Key::Named(Named::ArrowDown) => Some(Down),
        Key::Named(Named::Escape | Named::BrowserBack | Named::GoBack) if !repeat => Some(Back),
        Key::Named(Named::Backspace | Named::Delete) => Some(Erase),
        Key::Named(Named::Space) | Key::Character(" ")
            if modifiers.shift()
                && !modifiers.control()
                && !modifiers.logo()
                && !modifiers.alt() =>
        {
            Some(Type(" ".into()))
        }
        Key::Named(Named::Space) | Key::Character(" ") if modifiers.is_empty() => {
            (!repeat).then_some(Select)
        }
        _ if !modifiers.control() && !modifiers.logo() && !modifiers.alt() => text
            .filter(|text| {
                text.bytes()
                    .all(|byte| byte.is_ascii_graphic() || byte == b' ')
            })
            .map(|text| Type(text.to_string())),
        _ => None,
    }
}

fn remote_event(event: Event, status: event::Status, _: window::Id) -> Option<Message> {
    if let Event::Window(window::Event::Unfocused) = event {
        return Some(Message::CancelSelect);
    }
    if let Event::Keyboard(keyboard::Event::KeyReleased {
        key, physical_key, ..
    }) = &event
    {
        return select_key(key, *physical_key).map(Message::SelectUp);
    }
    if status == event::Status::Ignored
        && let Event::Mouse(event) = &event
    {
        return match event {
            mouse::Event::ButtonPressed(mouse::Button::Back) => Some(Message::Remote(Input::Back)),
            mouse::Event::WheelScrolled { delta } => Some(Message::Scrolled(match delta {
                mouse::ScrollDelta::Lines { y, .. } => -y,
                mouse::ScrollDelta::Pixels { y, .. } => -y / SCROLL_ROW,
            })),
            _ => None,
        };
    }
    let (
        event::Status::Ignored,
        Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            physical_key,
            repeat,
            modifiers,
            ..
        }),
    ) = (status, event)
    else {
        return None;
    };

    if let Some(key) = select_key(&key, physical_key) {
        return (!repeat).then_some(Message::SelectDown(key));
    }
    // By position: a remote's Home button is not the Home key.
    let rows = match physical_key {
        Physical::Code(Code::Home) => Some(i32::MIN),
        Physical::Code(Code::End) => Some(i32::MAX),
        Physical::Code(Code::PageUp) => Some(-PAGE_ROWS),
        Physical::Code(Code::PageDown) => Some(PAGE_ROWS),
        _ => None,
    };
    if let Some(rows) = rows.filter(|_| matches!(key, Key::Named(_))) {
        return Some(Message::Remote(Input::Scroll(rows)));
    }
    let input = match key.as_ref() {
        Key::Named(Named::Escape) if !repeat => return Some(Message::Escape),
        Key::Named(Named::Tab) if modifiers.shift() => Input::PreviousGroup,
        Key::Named(Named::Tab) => Input::NextGroup,
        Key::Named(Named::ContextMenu) if !repeat => Input::Menu,
        Key::Named(Named::F10) if modifiers.shift() && !repeat => Input::Menu,
        Key::Named(Named::ArrowLeft) => Input::Left,
        Key::Named(Named::ArrowRight) => Input::Right,
        Key::Named(Named::ArrowUp) => Input::Up,
        Key::Named(Named::ArrowDown) => Input::Down,
        Key::Named(Named::Backspace | Named::BrowserBack | Named::GoBack) if !repeat => Input::Back,
        _ => return None,
    };

    Some(Message::Remote(input))
}

fn select_key(key: &Key, physical: Physical) -> Option<SelectKey> {
    // Iced drops unidentified logical keysyms; Winit preserves the evdev scancode here.
    const KEY_OK: u32 = 0x160;
    const KEY_SELECT: u32 = 0x161;
    if matches!(
        physical,
        Physical::Unidentified(NativeCode::Xkb(KEY_OK | KEY_SELECT))
    ) {
        return Some(SelectKey::Remote(physical));
    }
    match key.as_ref() {
        Key::Named(Named::Enter) => Some(SelectKey::Enter),
        Key::Named(Named::Space) | Key::Character(" ") => Some(SelectKey::Space),
        Key::Named(Named::Select | Named::Accept) => Some(SelectKey::Remote(physical)),
        _ => None,
    }
}

fn local_time() -> String {
    format_time(Local::now().time())
}

fn format_time(time: NaiveTime) -> String {
    time.format("%-I:%M %p").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tivi_with_focused_app() -> Tivi {
        let mut tivi = Tivi::new();
        tivi.apps.registered.push(apps::Registered::fixture("app"));
        let _ = tivi.navigate(Input::Down);
        assert_eq!(tivi.navigation.hold_target(), Some("app"));
        tivi
    }

    fn key_press(key: Key, physical_key: Physical, repeat: bool) -> Event {
        Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key,
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
            text: None,
            repeat,
        })
    }

    fn key_release(key: Key, physical_key: Physical) -> Event {
        Event::Keyboard(keyboard::Event::KeyReleased {
            key: key.clone(),
            modified_key: key,
            physical_key,
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::empty(),
        })
    }

    #[test]
    fn old_audio_poll_does_not_replace_newer_volume() {
        let mut tivi = Tivi::new();
        tivi.checking_device = true;
        tivi.device_epoch = 1;
        let current = device::AudioState {
            output: "Speaker".into(),
            percent: 45,
            muted: false,
        };
        let _ = tivi.update(Message::AudioFinished(Ok(current)));
        let _ = tivi.update(Message::AudioChecked(
            0,
            Ok(device::AudioState {
                output: "Speaker".into(),
                percent: 40,
                muted: false,
            }),
        ));
        assert_eq!(tivi.audio.unwrap().percent, 45);
        assert!(!tivi.checking_device);
    }

    #[test]
    fn old_settings_poll_cannot_replace_current_rows() {
        let mut tivi = Tivi::new();
        tivi.settings_page = Some(settings::Page::Bluetooth);
        tivi.settings_epoch = 2;
        tivi.settings_poll = Some(1);
        let current = settings::Row::new("state", "Radio", "Bluetooth", "Off", false);
        tivi.settings_rows = vec![current.clone()];

        let _ = tivi.update(Message::SettingsChecked(1, Err("Old page failed".into())));

        assert_eq!(tivi.settings_rows, vec![current]);
        assert!(tivi.settings_read_error.is_none());
        assert!(tivi.settings_poll.is_none());
    }

    #[test]
    fn close_waits_for_display_apply_and_verified_revert() {
        let mut tivi = Tivi::new();
        tivi.display_applying = true;
        let id = window::Id::unique();
        let _ = tivi.update(Message::CloseRequested(id));
        assert_eq!(tivi.close_requested, Some(id));
        assert!(!tivi.display_reverting);

        let _ = tivi.update(Message::SettingsFinished(
            settings::Page::Display,
            Ok(settings::Outcome::Display(settings::Preview::fixture())),
        ));
        assert!(tivi.display_preview.is_some());
        assert!(tivi.display_reverting);
        let _ = tivi.update(Message::DisplayReverted(Err(settings::RevertError::Retry(
            "Transient IPC failure".into(),
        ))));
        assert!(!tivi.display_reverting);
        assert!(tivi.display_preview.is_some());
        assert!(tivi.settings_controls_locked());

        let _ = tivi.update(Message::Tick);
        assert!(tivi.display_reverting);
        let _ = tivi.update(Message::DisplayReverted(Ok(())));
        assert!(tivi.display_preview.is_none());
        assert!(!tivi.display_reverting);
    }

    #[test]
    fn late_or_stale_display_expiry_cannot_keep_a_preview() {
        let mut tivi = Tivi::new();
        let deadline = Instant::now() + DISPLAY_CONFIRM;
        tivi.display_preview = Some((settings::Preview::fixture(), deadline));
        let _ = tivi.update(Message::DisplayExpired(deadline - DISPLAY_CONFIRM));
        assert!(!tivi.display_reverting);
        let _ = tivi.update(Message::DisplayExpired(deadline));
        assert!(tivi.display_reverting);
        assert!(tivi.display_preview.is_some());
        assert!(tivi.settings_controls_locked());
    }

    #[test]
    fn select_release_opens_but_release_after_hold_does_not() {
        let mut tivi = tivi_with_focused_app();
        let _ = tivi.select_down(SelectKey::Enter);
        let _ = tivi.select_up(SelectKey::Enter);
        assert!(tivi.pending_action);

        let mut tivi = tivi_with_focused_app();
        let _ = tivi.select_down(SelectKey::Enter);
        tivi.select_elapsed(tivi.select_nonce);
        assert!(tivi.navigation.hold_target().is_none());
        let _ = tivi.select_up(SelectKey::Enter);
        assert!(!tivi.pending_action);
    }

    #[test]
    fn native_remote_select_supports_tap_hold_and_wifi_form() {
        let window = window::Id::unique();
        let ignored = event::Status::Ignored;
        let captured = event::Status::Captured;
        for (evdev, other_evdev) in [(352, 353), (353, 352)] {
            let physical = Physical::Unidentified(NativeCode::Xkb(evdev));
            let other = Physical::Unidentified(NativeCode::Xkb(other_evdev));
            let press = |repeat| key_press(Key::Unidentified, physical, repeat);
            let release = |physical| key_release(Key::Unidentified, physical);
            let mut tivi = tivi_with_focused_app();
            let _ = tivi.update(remote_event(press(false), ignored, window).unwrap());
            assert!(!tivi.pending_action);
            let _ = tivi.update(remote_event(release(other), ignored, window).unwrap());
            assert!(tivi.select_hold.is_some());
            assert!(remote_event(press(true), ignored, window).is_none());
            assert!(remote_event(press(false), captured, window).is_none());
            let _ = tivi.update(remote_event(release(physical), captured, window).unwrap());
            assert!(tivi.pending_action);

            let mut tivi = tivi_with_focused_app();
            let _ = tivi.update(remote_event(press(false), ignored, window).unwrap());
            let _ = tivi.update(Message::SelectElapsed(tivi.select_nonce));
            let _ = tivi.update(remote_event(release(physical), ignored, window).unwrap());
            assert!(tivi.navigation.hold_target().is_none());
            assert!(!tivi.pending_action);

            let mut form = wifi_form::Form::new("Fixture".into(), false);
            let input = wifi_key_event(press(false), ignored, window).unwrap();
            assert!(matches!(form.update(input), wifi_form::Outcome::Cancel));
            assert!(wifi_key_event(press(true), ignored, window).is_none());
            assert!(wifi_key_event(press(false), captured, window).is_none());
            assert!(wifi_key_event(release(physical), ignored, window).is_none());
        }
        for key in [Key::Named(Named::Home), Key::Named(Named::BrowserHome)] {
            let physical = Physical::Unidentified(NativeCode::Xkb(172));
            assert!(remote_event(key_press(key, physical, false), ignored, window).is_none());
        }
    }

    #[test]
    fn a_touchpad_moves_whole_rows() {
        let mut tivi = tivi_with_focused_app();
        for _ in 0..3 {
            let _ = tivi.update(Message::Scrolled(0.4));
        }
        assert!((tivi.scrolled - 0.2).abs() < 0.001);
    }

    #[test]
    fn home_discards_select_hold_and_rolls_back_preview_including_late_apply() {
        let mut tivi = tivi_with_focused_app();
        let _ = tivi.select_down(SelectKey::Enter);
        let _ = tivi.update(Message::Home);
        let _ = tivi.select_up(SelectKey::Enter);
        assert!(!tivi.pending_action);
        assert!(tivi.select_hold.is_none());
        assert!(tivi.focusing_home);

        for applying in [false, true] {
            let mut tivi = Tivi::new();
            tivi.navigation.activate(Action::Settings);
            tivi.navigation
                .activate(Action::Open(ui::Category::Display));
            tivi.settings_page = Some(settings::Page::Display);
            tivi.display_applying = applying;
            tivi.settings_busy = applying;
            if !applying {
                tivi.display_preview = Some((
                    settings::Preview::fixture(),
                    Instant::now() + DISPLAY_CONFIRM,
                ));
            }
            let _ = tivi.update(Message::Home);
            assert_eq!(tivi.navigation.settings_page(), None);
            assert_eq!(tivi.display_reverting, !applying);
            if applying {
                let _ = tivi.update(Message::SettingsFinished(
                    settings::Page::Display,
                    Ok(settings::Outcome::Display(settings::Preview::fixture())),
                ));
            }
            assert!(tivi.display_preview.is_some());
            assert!(tivi.display_reverting);
            let _ = tivi.update(Message::DisplayReverted(Err(settings::RevertError::Retry(
                "Transient IPC failure".into(),
            ))));
            let _ = tivi.update(Message::Tick);
            assert!(tivi.display_reverting);
            let _ = tivi.update(Message::DisplayReverted(Ok(())));
            assert!(tivi.display_preview.is_none());
        }
    }

    #[test]
    fn home_latches_rollback_even_if_display_is_reentered_before_apply_finishes() {
        for ambiguous in [false, true] {
            let mut tivi = Tivi::new();
            let display = settings::Page::Display;
            let open_display = |tivi: &mut Tivi| {
                let _ = tivi.update(Message::Clicked(Action::Settings));
                let _ = tivi.update(Message::Clicked(Action::Open(ui::Category::Display)));
                assert_eq!(tivi.settings_page, Some(display));
            };
            open_display(&mut tivi);
            tivi.display_applying = true;
            tivi.settings_busy = true;
            let _ = tivi.update(Message::Home);
            assert!(tivi.display_revert_after_apply);
            open_display(&mut tivi);

            let preview = settings::Preview::fixture();
            let result = if ambiguous {
                Err(settings::ActionError {
                    message: "Display apply acknowledgement timed out".into(),
                    recovery: Some(Box::new(preview)),
                })
            } else {
                Ok(settings::Outcome::Display(preview))
            };
            let _ = tivi.update(Message::SettingsFinished(display, result));
            assert!(!tivi.display_revert_after_apply);
            assert!(tivi.display_reverting);
            assert!(tivi.settings_rows.is_empty());
            assert!(tivi.settings_controls_locked());
            let _ = tivi.update(Message::SettingsSelected("keep".into()));
            assert!(tivi.display_preview.is_some());
            let _ = tivi.update(Message::DisplayReverted(Ok(())));
            assert!(tivi.display_preview.is_none());
        }
    }

    #[test]
    fn home_cancels_idle_wifi_but_keeps_active_cleanup_until_matching_completion() {
        for busy in [false, true] {
            let mut tivi = Tivi::new();
            tivi.navigation.activate(Action::Settings);
            tivi.navigation
                .activate(Action::Open(ui::Category::Network));
            tivi.settings_page = Some(settings::Page::Network);
            tivi.wifi_visit = 2;
            tivi.wifi = Some(WifiSetup {
                id: "join:open:fixture".into(),
                form: wifi_form::Form::new("Fixture".into(), false),
                busy,
                dismiss_on_finish: false,
                error: None,
            });
            let _ = tivi.update(Message::Home);
            assert!(tivi.navigation.settings_page().is_none());
            assert!(tivi.focusing_home);
            assert!(tivi.visible_wifi().is_none());
            if busy {
                let _ = tivi.update(Message::WifiInput(2, wifi_form::Input::Back));
                let _ = tivi.update(Message::WifiFinished(1, Ok(())));
                assert!(tivi.wifi.as_ref().unwrap().busy);
                let _ = tivi.update(Message::WifiFinished(
                    2,
                    Err(settings::JoinError::Trial("Could not connect".into())),
                ));
            }
            assert!(tivi.wifi.is_none());
        }
    }

    #[test]
    fn second_action_reports_busy_without_replacing_current_action() {
        let mut tivi = tivi_with_focused_app();
        tivi.pending_action = true;
        let _ = tivi.navigate(Input::Activate);
        assert!(tivi.pending_action);
        assert_eq!(tivi.app_error, Some(APP_BUSY));
    }

    #[test]
    fn failed_window_query_preserves_startup_launch_grace() {
        let mut tivi = Tivi::new();
        let target = AppRequest {
            id: "slow-app.desktop".into(),
            command: AppCommand::Open,
        };
        let _ = tivi.update(Message::AppActionFinished(target.clone(), Ok(true)));
        let before = tivi.launch_grace.clone();
        assert_eq!(before.len(), 1);

        let _ = tivi.update(Message::AppActionFinished(
            target,
            Err("Niri query failed".into()),
        ));
        assert_eq!(tivi.launch_grace, before);
        assert!(tivi.app_error.is_some());
    }

    #[test]
    fn the_desktop_stays_put_and_opens_pages_elsewhere() {
        for action in [Action::Settings, Action::Power] {
            let mut tivi = tivi_with_focused_app();
            tivi.desktop = true;
            let _ = tivi.update(Message::Clicked(action));
            assert!(tivi.navigation.at_rest());
            let _ = tivi.update(Message::Escape);
            assert!(tivi.close_requested.is_none());
        }
        let mut tivi = tivi_with_focused_app();
        tivi.desktop = true;
        let _ = tivi.update(Message::AppMenu("app".into()));
        assert!(!tivi.navigation.at_rest());
        let _ = tivi.update(Message::Escape);
        assert!(tivi.navigation.at_rest());
    }

    #[test]
    fn clock_uses_twelve_hour_time() {
        for (hour, minute, expected) in [
            (0, 5, "12:05 AM"),
            (9, 3, "9:03 AM"),
            (12, 0, "12:00 PM"),
            (23, 59, "11:59 PM"),
        ] {
            assert_eq!(
                format_time(NaiveTime::from_hms_opt(hour, minute, 0).unwrap()),
                expected
            );
        }
    }

    #[test]
    fn an_old_timer_or_other_key_release_cannot_consume_a_new_hold() {
        let mut tivi = Tivi::new();
        tivi.select_hold = Some(SelectHold {
            key: SelectKey::Enter,
            nonce: 2,
            target: "app".into(),
            started: Instant::now(),
        });
        tivi.select_elapsed(1);
        let _ = tivi.select_up(SelectKey::Space);
        assert!(tivi.select_hold.is_some());
        let _ = tivi.update(Message::CancelSelect);
        tivi.select_elapsed(2);
        assert!(tivi.select_hold.is_none());
    }

    #[test]
    fn wifi_keys_distinguish_select_space_and_password_space() {
        let press = |key: Named, modifiers, repeat| {
            wifi_key_event(
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: Key::Named(key),
                    modified_key: Key::Named(key),
                    physical_key: keyboard::key::Physical::Unidentified(
                        keyboard::key::NativeCode::Unidentified,
                    ),
                    location: keyboard::Location::Standard,
                    modifiers,
                    text: None,
                    repeat,
                }),
                event::Status::Ignored,
                window::Id::unique(),
            )
        };
        use keyboard::Modifiers;
        use wifi_form::Input;
        assert!(matches!(
            press(Named::Space, Modifiers::empty(), false),
            Some(Input::Select)
        ));
        assert!(matches!(
            press(Named::Space, Modifiers::SHIFT, false),
            Some(Input::Type(text)) if text == " "
        ));
        assert!(press(Named::Enter, Modifiers::empty(), true).is_none());
    }

    #[test]
    fn stale_wifi_input_cannot_act_on_a_new_form() {
        let mut tivi = Tivi::new();
        tivi.wifi_visit = 2;
        tivi.wifi = Some(WifiSetup {
            id: "join:open:fixture".into(),
            form: wifi_form::Form::new("Fixture".into(), false),
            busy: false,
            dismiss_on_finish: false,
            error: None,
        });
        let _ = tivi.wifi_input(1, wifi_form::Input::Back);
        assert!(tivi.wifi.is_some());
        let _ = tivi.wifi_input(2, wifi_form::Input::Back);
        assert!(tivi.wifi.is_none());
    }

    #[test]
    fn wifi_trial_failure_retries_but_uncertain_save_exits_and_refreshes() {
        let mut tivi = Tivi::new();
        tivi.wifi_visit = 2;
        tivi.wifi = Some(WifiSetup {
            id: "join:open:fixture".into(),
            form: wifi_form::Form::new("Fixture".into(), false),
            busy: true,
            dismiss_on_finish: false,
            error: None,
        });
        let _ = tivi.wifi_finished(1, Ok(()));
        assert!(tivi.wifi.as_ref().unwrap().busy);
        let _ = tivi.wifi_finished(2, Err(settings::JoinError::Trial("Try again.".into())));
        let setup = tivi.wifi.as_mut().unwrap();
        assert!(!setup.busy);
        assert_eq!(setup.error.as_deref(), Some("Try again."));
        setup.busy = true;
        let _ = tivi.wifi_finished(
            2,
            Err(settings::JoinError::SaveUncertain(
                "Check Saved Wi-Fi.".into(),
            )),
        );
        assert!(tivi.wifi.is_none());
        assert_eq!(tivi.settings_error.as_deref(), Some("Check Saved Wi-Fi."));
        assert!(tivi.settings_waiting_refresh);
    }

    #[test]
    fn remote_ignores_captured_events_and_repeats_only_arrows() {
        let key_press = |key, repeat, status| {
            let key = Key::Named(key);
            remote_event(
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: key.clone(),
                    modified_key: key,
                    physical_key: keyboard::key::Physical::Unidentified(
                        keyboard::key::NativeCode::Unidentified,
                    ),
                    location: keyboard::Location::Standard,
                    modifiers: keyboard::Modifiers::empty(),
                    text: None,
                    repeat,
                }),
                status,
                window::Id::unique(),
            )
        };

        for key in [Named::Enter, Named::Space, Named::Select, Named::Accept] {
            assert!(matches!(
                key_press(key, false, event::Status::Ignored),
                Some(Message::SelectDown(_))
            ));
            assert!(key_press(key, true, event::Status::Ignored).is_none());
            assert!(key_press(key, false, event::Status::Captured).is_none());
            let key = Key::Named(key);
            assert!(matches!(
                remote_event(
                    Event::Keyboard(keyboard::Event::KeyReleased {
                        key: key.clone(),
                        modified_key: key,
                        physical_key: keyboard::key::Physical::Unidentified(
                            keyboard::key::NativeCode::Unidentified,
                        ),
                        location: keyboard::Location::Standard,
                        modifiers: keyboard::Modifiers::empty(),
                    }),
                    event::Status::Ignored,
                    window::Id::unique()
                ),
                Some(Message::SelectUp(_))
            ));
        }

        assert!(matches!(
            key_press(Named::Escape, false, event::Status::Ignored),
            Some(Message::Escape)
        ));
        for key in [Named::Backspace, Named::BrowserBack] {
            assert!(matches!(
                key_press(key, false, event::Status::Ignored),
                Some(Message::Remote(Input::Back))
            ));
            assert!(key_press(key, true, event::Status::Ignored).is_none());
        }

        assert!(matches!(
            key_press(Named::ArrowDown, true, event::Status::Ignored),
            Some(Message::Remote(Input::Down))
        ));
    }
}
