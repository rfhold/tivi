use std::borrow::Cow;
use std::ops::Range;

use iced::widget::{
    Space, button, column, container, image, mouse_area, responsive, row, stack, svg, text, tooltip,
};
use iced::{Border, Color, Element, Fill, Length};

use crate::Message;
use crate::apps::{Apps, Registered};
use crate::device::{AudioAction, AudioState, PowerAction, PowerState};
use crate::dots::{self, Picture};
use crate::settings::{Page as SettingsPage, Row as SettingsRow};
use crate::tray::{Graphic, Icon};

#[path = "app_art.rs"]
pub(crate) mod app_art;

const BACKGROUND: Color = Color::BLACK;
const PLATE: Color = Color::from_rgb8(17, 17, 20);
const HOVER_SURFACE: Color = Color::from_rgb8(23, 24, 27);
/// Panels on the desktop.
pub(crate) const PANEL: Color = Color::from_rgb8(9, 9, 11);
pub(crate) const HAIRLINE: Color = Color::from_rgb8(28, 29, 32);
pub(crate) const TEXT: Color = Color::from_rgb8(196, 199, 205);
pub(crate) const FOCUS_TEXT: Color = Color::from_rgb8(241, 243, 247);
pub(crate) const MUTED: Color = Color::from_rgb8(149, 153, 162);
pub(crate) const INACTIVE: Color = Color::from_rgb8(121, 125, 133);
/// Warm marks where the person is, cool what the system reports.
pub(crate) const YOU: Color = Color::from_rgb8(250, 245, 235);
pub(crate) const SYSTEM: Color = Color::from_rgb8(179, 199, 230);
pub(crate) const FAILED: Color = Color::from_rgb8(255, 122, 105);

/// Room for the split layout: a list beside large dot artwork or a detail pane.
const SPLIT: iced::Size = iced::Size::new(860.0, 600.0);
const LIST_WIDTH: u32 = 520;
const RAIL_WIDTH: u32 = 290;
/// How far the lit dots run behind a focused row; the narrowest row is wider.
const FIELD_REACH: u32 = 280;
const HEADER_GAP: u32 = 8;
const TRAY_GAP: u32 = 4;
const BREADCRUMB_HEIGHT: u32 = 20;
const MENU_HEADING_GAP: u32 = 3;
const PAGER_GAP: u32 = 6;
const APP_ERROR_HEIGHT: u32 = 22;
const COUNTDOWN_HEIGHT: u32 = 112;
const SETTINGS_ICON: &[u8] = include_bytes!("icons/settings.svg");
pub(crate) const SEARCH_ICON: &[u8] = include_bytes!("icons/search.svg");
const POWER_ICON: &[u8] = include_bytes!("icons/power.svg");
const BACK_ICON: &[u8] = include_bytes!("icons/back.svg");
const CHEVRON_ICON: &[u8] = include_bytes!("icons/chevron.svg");
const SLEEP_ICON: &[u8] = include_bytes!("icons/sleep.svg");
const RESTART_ICON: &[u8] = include_bytes!("icons/restart.svg");
const STATUS_ICON: &[u8] = include_bytes!("icons/status.svg");
const APPS_ICON: &[u8] = include_bytes!("icons/apps.svg");
const PREVIOUS_ICON: &[u8] = include_bytes!("icons/previous.svg");
const CLOSE_ICON: &[u8] = include_bytes!("icons/close.svg");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Category {
    Network,
    Bluetooth,
    Display,
    Audio,
    Update,
}

impl Category {
    fn label(self) -> &'static str {
        match self {
            Self::Network => "Wi-Fi / Network",
            Self::Bluetooth => "Bluetooth",
            Self::Display => "Display",
            Self::Audio => "Audio",
            Self::Update => "Update",
        }
    }

    fn icon(self) -> &'static [u8] {
        match self {
            Self::Network => include_bytes!("icons/network.svg"),
            Self::Bluetooth => include_bytes!("icons/bluetooth.svg"),
            Self::Display => include_bytes!("icons/display.svg"),
            Self::Audio => include_bytes!("icons/audio.svg"),
            Self::Update => include_bytes!("icons/update.svg"),
        }
    }

    fn note(self) -> &'static str {
        match self {
            Self::Network => "Wired and wireless connections",
            Self::Bluetooth => "Remotes, headphones and controllers",
            Self::Display => "Resolution, refresh rate and interface size",
            Self::Audio => "Volume, mute and where sound plays",
            Self::Update => "Version and available packages",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    Power,
    Settings,
    Open(Category),
    Back,
    AudioOutput,
    Volume,
    Audio(AudioAction),
    PowerOption(PowerAction),
    ConfirmPower { action: PowerAction, visit: u64 },
}

impl Action {
    fn label(self) -> &'static str {
        match self {
            Self::Power => "Power",
            Self::Settings => "Settings",
            Self::Open(category) => category.label(),
            Self::Back => "Back",
            Self::AudioOutput => "Output Device",
            Self::Volume => "Volume",
            Self::Audio(AudioAction::Down) => "Volume Down",
            Self::Audio(AudioAction::Up) => "Volume Up",
            Self::Audio(AudioAction::ToggleMute) => "Mute",
            Self::PowerOption(action) | Self::ConfirmPower { action, .. } => power_label(action),
        }
    }
}

fn power_label(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Sleep => "Sleep",
        PowerAction::Restart => "Restart",
        PowerAction::ShutDown => "Shut Down",
    }
}

fn power_icon(action: PowerAction) -> &'static [u8] {
    match action {
        PowerAction::Sleep => SLEEP_ICON,
        PowerAction::Restart => RESTART_ICON,
        PowerAction::ShutDown => POWER_ICON,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DeviceRequest {
    Audio(AudioAction),
    Power(PowerAction),
}

#[derive(Clone, Copy)]
pub(crate) struct DeviceView<'a> {
    pub(crate) audio: Option<&'a AudioState>,
    pub(crate) power: &'a PowerState,
    pub(crate) busy: bool,
    pub(crate) error: Option<&'a str>,
    pub(crate) settings_rows: &'a [SettingsRow],
    pub(crate) settings_busy: bool,
    pub(crate) settings_error: Option<&'a str>,
    pub(crate) display_preview: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Input {
    Left,
    Right,
    Up,
    Down,
    Activate,
    Back,
    /// Moves this many rows, stopping at the ends.
    Scroll(i32),
    /// The next or previous group of controls, as Tab does.
    NextGroup,
    PreviousGroup,
    /// Opens the menu that holding Select opens.
    Menu,
    AppPage(usize),
    AppMenuCommand(AppCommand),
    SettingsWindow {
        visit: u64,
        index: usize,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AppCommand {
    Open,
    Close,
    Relaunch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AppRequest {
    pub(crate) id: String,
    pub(crate) command: AppCommand,
}

impl AppCommand {
    fn label(self) -> &'static str {
        match self {
            Self::Open => "Open",
            Self::Close => "Close",
            Self::Relaunch => "Relaunch",
        }
    }
}

fn app_index(apps: &Apps, id: &str) -> Option<usize> {
    apps.registered.iter().position(|app| app.id == id)
}

fn running(apps: &Apps, id: &str) -> bool {
    apps.windows_error.is_none() && apps.running.iter().any(|candidate| candidate == id)
}

fn app_commands(apps: &Apps, id: &str) -> &'static [AppCommand] {
    if running(apps, id) {
        &[AppCommand::Open, AppCommand::Close, AppCommand::Relaunch]
    } else {
        &[AppCommand::Open]
    }
}

#[derive(Debug, Clone)]
struct AppFocus {
    id: String,
    index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Page {
    AudioOutput,
    Home,
    Power,
    ConfirmPower(PowerAction),
    Settings,
    Detail(Category),
}

const POWER_OPTIONS: [Action; 3] = [
    Action::PowerOption(PowerAction::Sleep),
    Action::PowerOption(PowerAction::Restart),
    Action::PowerOption(PowerAction::ShutDown),
];

impl Page {
    fn actions(self) -> &'static [Action] {
        match self {
            Self::Home => &[Action::Settings, Action::Power],
            Self::Settings => &[
                Action::Open(Category::Network),
                Action::Open(Category::Bluetooth),
                Action::Open(Category::Display),
                Action::Open(Category::Audio),
                Action::Open(Category::Update),
            ],
            Self::Power => &POWER_OPTIONS,
            Self::Detail(Category::Audio) => &[
                Action::Volume,
                Action::Audio(AudioAction::ToggleMute),
                Action::AudioOutput,
            ],
            Self::ConfirmPower(_) | Self::Detail(_) | Self::AudioOutput => &[],
        }
    }
}

#[derive(Debug, Clone)]
struct Picker {
    parent: String,
    focus: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Navigation {
    page: Page,
    /// The bar has the rest, so Home is only its apps.
    apps_only: bool,
    focus: usize,
    back_focused: bool,
    apps_focused: bool,
    app_focus: Option<AppFocus>,
    app_menu: Option<AppCommand>,
    audio_available: bool,
    power_available: [bool; POWER_OPTIONS.len()],
    device_request: Option<DeviceRequest>,
    confirm_visit: u64,
    settings_rows: Vec<SettingsRow>,
    settings_focus: Option<usize>,
    settings_anchor: usize,
    settings_locked: bool,
    settings_request: Option<String>,
    display_preview: bool,
    settings_visit: u64,
    picker: Option<Picker>,
}

impl Default for Navigation {
    fn default() -> Self {
        Self {
            page: Page::Home,
            apps_only: false,
            focus: 0,
            back_focused: false,
            apps_focused: false,
            app_focus: None,
            app_menu: None,
            audio_available: false,
            power_available: [false; POWER_OPTIONS.len()],
            device_request: None,
            confirm_visit: 0,
            settings_rows: Vec::new(),
            settings_focus: None,
            settings_anchor: 0,
            settings_locked: false,
            settings_request: None,
            display_preview: false,
            settings_visit: 0,
            picker: None,
        }
    }
}

impl Navigation {
    pub(crate) fn apps_only() -> Self {
        Self {
            apps_only: true,
            ..Self::default()
        }
    }

    pub(crate) fn go_home(&mut self) {
        self.move_to(Page::Home, Action::Settings);
        self.app_focus = None;
        self.device_request = None;
    }

    pub(crate) fn in_audio(&self) -> bool {
        self.page == Page::Detail(Category::Audio)
    }

    pub(crate) fn in_power(&self) -> bool {
        matches!(self.page, Page::Power | Page::ConfirmPower(_))
    }

    pub(crate) fn set_device_availability(&mut self, audio_available: bool, power: &PowerState) {
        self.audio_available = audio_available;
        if self.in_audio() && !audio_available && self.focused() != Action::AudioOutput {
            self.back_focused = true;
        }
        self.power_available = POWER_OPTIONS.map(|option| {
            let Action::PowerOption(action) = option else {
                unreachable!()
            };
            power.allows(action)
        });
    }

    pub(crate) fn take_device_request(&mut self) -> Option<DeviceRequest> {
        self.device_request.take()
    }

    pub(crate) fn settings_page(&self) -> Option<SettingsPage> {
        Some(match self.page {
            Page::Detail(Category::Network) => SettingsPage::Network,
            Page::Detail(Category::Bluetooth) => SettingsPage::Bluetooth,
            Page::Detail(Category::Display) => SettingsPage::Display,
            Page::Detail(Category::Update) => SettingsPage::Update,
            Page::AudioOutput => SettingsPage::AudioOutput,
            _ => return None,
        })
    }

    pub(crate) fn set_settings_rows(
        &mut self,
        rows: &[SettingsRow],
        locked: bool,
        display_preview: bool,
    ) {
        let Some(page) = self.settings_page() else {
            return;
        };
        let display_preview = page == SettingsPage::Display && display_preview;
        let (focused, anchor) = if self.display_preview != display_preview {
            self.settings_visit = self.settings_visit.wrapping_add(1);
            self.picker = None;
            self.back_focused = true;
            (None, 0)
        } else {
            let new_index = |index: usize| {
                self.settings_rows
                    .get(index)
                    .and_then(|old| rows.iter().position(|entry| entry.id == old.id))
            };
            (
                self.settings_focus.and_then(new_index),
                new_index(self.settings_anchor).unwrap_or(self.settings_anchor),
            )
        };

        if let Some(picker) = &mut self.picker {
            let old = self
                .settings_rows
                .iter()
                .find(|row| row.id == picker.parent);
            let new = rows
                .iter()
                .find(|row| row.id == picker.parent && row.enabled && !row.choices.is_empty());
            match (old, new) {
                (Some(old), Some(new)) => {
                    let old_current = old.choices.iter().find(|choice| choice.current);
                    let new_current = new.choices.iter().find(|choice| choice.current);
                    if old_current.map(|choice| &choice.id) != new_current.map(|choice| &choice.id)
                        || picker
                            .focus
                            .as_ref()
                            .is_some_and(|id| !new.choices.iter().any(|choice| &choice.id == id))
                    {
                        picker.focus = None;
                    }
                    if old.choices.len() != new.choices.len()
                        || !old.choices.iter().all(|old| {
                            new.choices
                                .iter()
                                .any(|new| old.id == new.id && old.current == new.current)
                        })
                    {
                        self.settings_visit = self.settings_visit.wrapping_add(1);
                    }
                }
                _ => {
                    self.picker = None;
                    self.settings_visit = self.settings_visit.wrapping_add(1);
                    self.back_focused = true;
                }
            }
        }
        self.settings_rows = rows
            .iter()
            .cloned()
            .map(|mut row| {
                row.enabled &= !display_preview || matches!(row.id.as_str(), "keep" | "revert");
                row
            })
            .collect();
        self.settings_locked = locked;
        self.display_preview = display_preview;
        self.settings_focus = focused;
        if self
            .settings_focus
            .is_none_or(|index| !self.settings_rows[index].enabled)
        {
            self.back_focused = true;
        }
        self.settings_anchor = if self.back_focused {
            anchor
        } else {
            focused.unwrap_or(anchor)
        }
        .min(rows.len().saturating_sub(1));
    }

    pub(crate) fn take_settings_request(&mut self) -> Option<String> {
        self.settings_request.take()
    }

    pub(crate) fn select_settings(&mut self, selection: &str) {
        let Some((visit, id)) = selection.split_once(':') else {
            return;
        };
        if visit.parse::<u64>().ok() != Some(self.settings_visit) {
            return;
        }
        if self.picker.is_some() {
            self.activate_choice(id);
        } else if let Some(index) = self.settings_rows.iter().position(|row| row.id == id) {
            self.activate_settings_row(index);
        }
    }

    fn activate_settings_row(&mut self, index: usize) {
        if !self.settings_row_enabled(index) || self.settings_request.is_some() {
            return;
        }
        let row = &self.settings_rows[index];
        if row.choices.is_empty() {
            self.request_settings_row(index);
        } else {
            self.picker = Some(Picker {
                parent: row.id.clone(),
                focus: row
                    .choices
                    .iter()
                    .find(|choice| choice.current)
                    .map(|choice| choice.id.clone()),
            });
            self.settings_visit = self.settings_visit.wrapping_add(1);
        }
        self.focus_settings_row(index);
    }

    fn request_settings_row(&mut self, index: usize) -> bool {
        if self.settings_page().is_some()
            && self.settings_request.is_none()
            && self.settings_row_enabled(index)
        {
            self.settings_request = Some(self.settings_rows[index].id.clone());
            true
        } else {
            false
        }
    }

    fn settings_row_enabled(&self, index: usize) -> bool {
        !self.settings_locked && self.settings_rows.get(index).is_some_and(|row| row.enabled)
    }

    fn focus_settings_row(&mut self, index: usize) {
        self.settings_focus = Some(index);
        self.settings_anchor = index;
        self.back_focused = false;
    }

    fn settings_input(&mut self, input: Input) {
        if self.picker.is_some() {
            self.picker_input(input);
            return;
        }
        match input {
            Input::Activate if self.back_focused => self.back(),
            Input::Activate => {
                if let Some(index) = self.settings_focus {
                    self.activate_settings_row(index);
                }
            }
            Input::Back => self.back(),
            Input::Left => self.back_focused = true,
            Input::Up | Input::Down if self.back_focused && !self.display_preview => {
                self.settings_anchor = if matches!(input, Input::Up) {
                    self.settings_anchor.saturating_sub(1)
                } else {
                    (self.settings_anchor + 1).min(self.settings_rows.len().saturating_sub(1))
                };
            }
            Input::SettingsWindow { visit, index }
                if visit == self.settings_visit && index < self.settings_rows.len() =>
            {
                self.settings_anchor = index;
                self.back_focused = true;
            }
            Input::Right | Input::Up | Input::Down if !self.settings_locked => {
                let focus = self.settings_focus.unwrap_or(self.settings_anchor);
                let mut options = self
                    .settings_rows
                    .iter()
                    .enumerate()
                    .filter_map(|(index, row)| row.enabled.then_some(index));
                let next = match input {
                    Input::Right => options.min_by_key(|&index| index.abs_diff(focus)),
                    Input::Up if !self.back_focused => {
                        options.take_while(|&index| index < focus).last()
                    }
                    Input::Down if !self.back_focused => options.find(|&index| index > focus),
                    _ => None,
                };
                if let Some(index) = next {
                    self.focus_settings_row(index);
                }
            }
            _ => {}
        }
    }

    fn picker_row(&self) -> Option<(&Picker, &SettingsRow)> {
        let picker = self.picker.as_ref()?;
        let row = self
            .settings_rows
            .iter()
            .find(|row| row.id == picker.parent)?;
        Some((picker, row))
    }

    fn activate_choice(&mut self, id: &str) {
        if self.settings_locked || self.settings_request.is_some() {
            return;
        }
        if let Some((_, row)) = self.picker_row()
            && row.enabled
            && let Some(choice) = row.choices.iter().find(|choice| choice.id == id)
        {
            if !choice.current {
                self.settings_request = Some(choice.id.clone());
            }
            self.close_picker();
        }
    }

    fn close_picker(&mut self) {
        if let Some(picker) = self.picker.take() {
            self.settings_visit = self.settings_visit.wrapping_add(1);
            if let Some(index) = self
                .settings_rows
                .iter()
                .position(|row| row.id == picker.parent)
            {
                self.focus_settings_row(index);
            }
        }
    }

    fn picker_input(&mut self, input: Input) {
        match input {
            Input::Back => self.close_picker(),
            Input::Left => self.back_focused = true,
            Input::Right if self.back_focused => self.back_focused = false,
            Input::Activate if self.back_focused => self.close_picker(),
            Input::Activate => {
                if let Some(id) = self.picker.as_ref().and_then(|picker| picker.focus.clone()) {
                    self.activate_choice(&id);
                }
            }
            Input::Up | Input::Down | Input::SettingsWindow { .. } => {
                let Some((picker, row)) = self.picker_row() else {
                    return;
                };
                let focus = row
                    .choices
                    .iter()
                    .position(|choice| Some(&choice.id) == picker.focus.as_ref());
                let next = match input {
                    Input::Up if !self.back_focused => focus.map(|index| index.saturating_sub(1)),
                    Input::Down if !self.back_focused => {
                        focus.map(|index| (index + 1).min(row.choices.len() - 1))
                    }
                    Input::SettingsWindow { visit, index } if visit == self.settings_visit => {
                        Some(index)
                    }
                    _ => return,
                };
                let next = next
                    .or_else(|| row.choices.iter().position(|choice| choice.current))
                    .unwrap_or(0);
                if let Some(choice) = row.choices.get(next) {
                    let id = choice.id.clone();
                    if let Some(picker) = &mut self.picker {
                        picker.focus = Some(id);
                    }
                    self.back_focused = false;
                }
            }
            _ => {}
        }
    }

    fn power_allowed(&self, action: PowerAction) -> bool {
        POWER_OPTIONS
            .iter()
            .position(|option| *option == Action::PowerOption(action))
            .is_some_and(|index| self.power_available[index])
    }

    fn actions(&self) -> impl Iterator<Item = Action> {
        let confirm = match self.page {
            Page::ConfirmPower(action) => Some(Action::ConfirmPower {
                action,
                visit: self.confirm_visit,
            }),
            _ => None,
        };
        self.page.actions().iter().copied().chain(confirm)
    }

    fn action_enabled(&self, action: Action) -> bool {
        match action {
            Action::Volume | Action::Audio(_) => self.audio_available,
            Action::PowerOption(action) | Action::ConfirmPower { action, .. } => {
                self.power_allowed(action)
            }
            _ => true,
        }
    }

    fn focused(&self) -> Action {
        if self.back_focused {
            Action::Back
        } else {
            self.actions()
                .nth(self.focus)
                .expect("focus must be an action on the page")
        }
    }

    fn focus_control(&mut self, input: Input) {
        let index = {
            let mut actions = self
                .actions()
                .enumerate()
                .filter(|&(_, action)| self.action_enabled(action))
                .map(|(index, _)| index);
            match input {
                Input::Right => actions.min_by_key(|&index| index != self.focus),
                Input::Up => actions.take_while(|&index| index < self.focus).last(),
                Input::Down => actions.find(|&index| index > self.focus),
                _ => None,
            }
        };
        if let Some(index) = index {
            self.focus = index;
            self.back_focused = false;
        }
    }

    pub(crate) fn input(&mut self, input: Input, apps: &Apps) -> Option<AppRequest> {
        if let Some(command) = self.app_menu {
            return self.app_menu_input(input, command, apps);
        }
        if self.page == Page::Home {
            return self.home_input(input, apps);
        }
        match input {
            Input::Scroll(rows) => {
                let step = if rows < 0 { Input::Up } else { Input::Down };
                // No page has more rows than this, and the ends hold.
                for _ in 0..rows.unsigned_abs().min(64) {
                    self.input(step, apps);
                }
                return None;
            }
            // Not Left, which turns the volume down on its row.
            Input::NextGroup | Input::PreviousGroup if self.back_focused => {
                return self.input(Input::Right, apps);
            }
            Input::NextGroup | Input::PreviousGroup => {
                self.back_focused = true;
                return None;
            }
            _ => {}
        }
        if self.settings_page().is_some() {
            self.settings_input(input);
            return None;
        }
        if self.in_audio() && self.focused() == Action::Volume {
            match input {
                Input::Left => {
                    self.activate(Action::Audio(AudioAction::Down));
                    return None;
                }
                Input::Right => {
                    self.activate(Action::Audio(AudioAction::Up));
                    return None;
                }
                _ => {}
            }
        }

        match input {
            Input::Activate => self.activate(self.focused()),
            Input::Back => self.back(),
            Input::Left => self.back_focused = true,
            Input::Right => self.focus_control(input),
            Input::Up | Input::Down if !self.back_focused => {
                self.focus_control(input);
            }
            _ => {}
        }
        None
    }

    fn home_input(&mut self, input: Input, apps: &Apps) -> Option<AppRequest> {
        if self.apps_only
            && match input {
                Input::Back | Input::NextGroup | Input::PreviousGroup => true,
                Input::Up => self.app_index() == 0,
                _ => apps.registered.is_empty(),
            }
        {
            // There is nowhere else to go.
            return None;
        }
        match input {
            Input::Back => self.back(),
            Input::Up if self.apps_focused => match self.app_index().checked_sub(1) {
                Some(index) => self.focus_app_at(index, apps),
                None => self.apps_focused = false,
            },
            Input::Down if self.apps_focused => self.focus_app_at(self.app_index() + 1, apps),
            Input::Down => self.focus_app_at(self.app_index(), apps),
            Input::Left | Input::Right if !self.apps_focused => {
                self.focus = usize::from(matches!(input, Input::Right));
            }
            Input::Up | Input::Left | Input::Right => {}
            Input::Activate => {
                if let Some(id) = self.hold_target().map(str::to_owned) {
                    return self.select_app(id, apps);
                }
                self.activate(self.focused());
            }
            Input::AppPage(index) => self.focus_app_at(index, apps),
            Input::Scroll(rows) => {
                let last = apps.registered.len().saturating_sub(1);
                let index = self.app_index().saturating_add_signed(rows as isize);
                self.focus_app_at(index.min(last), apps);
            }
            Input::NextGroup | Input::PreviousGroup => {
                // Settings, Power, then the apps, and round again.
                let stop = if self.apps_focused { 2 } else { self.focus };
                let step = if matches!(input, Input::NextGroup) {
                    1
                } else {
                    2
                };
                match (stop + step) % 3 {
                    2 if !apps.registered.is_empty() => self.focus_app_at(self.app_index(), apps),
                    tool => {
                        self.apps_focused = false;
                        self.focus = tool % 2;
                    }
                }
            }
            Input::Menu => self.hold_select(apps),
            Input::AppMenuCommand(_) | Input::SettingsWindow { .. } => {}
        }
        None
    }

    fn app_menu_input(
        &mut self,
        input: Input,
        focused: AppCommand,
        apps: &Apps,
    ) -> Option<AppRequest> {
        if matches!(input, Input::Back) || (self.back_focused && matches!(input, Input::Activate)) {
            self.back();
            return None;
        }
        if let Input::Scroll(rows) = input {
            let step = if rows < 0 { Input::Up } else { Input::Down };
            return self.app_menu_input(step, focused, apps);
        }
        if matches!(input, Input::NextGroup | Input::PreviousGroup) {
            self.back_focused = !self.back_focused;
            return None;
        }
        let id = &self.app_focus.as_ref()?.id;
        app_index(apps, id)?;
        let commands = app_commands(apps, id);
        let index = commands.iter().position(|&candidate| candidate == focused);
        match input {
            Input::Left => self.back_focused = true,
            Input::Right => self.back_focused = false,
            Input::Up | Input::Down if !self.back_focused => {
                let next = index.map_or(0, |index| {
                    if matches!(input, Input::Up) {
                        index.saturating_sub(1)
                    } else {
                        (index + 1).min(commands.len() - 1)
                    }
                });
                self.app_menu = Some(commands[next]);
            }
            Input::Activate | Input::AppMenuCommand(_) => {
                let command = match input {
                    Input::AppMenuCommand(command) => command,
                    _ => focused,
                };
                if commands.contains(&command) {
                    let request = AppRequest {
                        id: id.clone(),
                        command,
                    };
                    self.back();
                    return Some(request);
                }
                self.app_menu = Some(AppCommand::Open);
            }
            _ => {}
        }
        None
    }

    pub(crate) fn should_hold_select(&self) -> bool {
        self.page == Page::Home
            && self.apps_focused
            && self.app_focus.is_some()
            && self.app_menu.is_none()
    }

    pub(crate) fn hold_target(&self) -> Option<&str> {
        self.app_focus
            .as_ref()
            .filter(|_| self.should_hold_select())
            .map(|focus| focus.id.as_str())
    }

    /// Goes back to Home from a page just opened, returning the word that
    /// opens it on its own.
    pub(crate) fn leave_home(&mut self) -> Option<&'static str> {
        let word = match self.page {
            Page::Home => return None,
            Page::Power | Page::ConfirmPower(_) => "power",
            _ => "settings",
        };
        self.back();
        Some(word)
    }

    /// Whether Home is showing with nothing open over it.
    pub(crate) fn at_rest(&self) -> bool {
        self.page == Page::Home && self.app_menu.is_none()
    }

    pub(crate) fn hold_select(&mut self, apps: &Apps) {
        if let Some(id) = self.hold_target().map(str::to_owned) {
            self.show_app_menu(id, apps);
        }
    }

    pub(crate) fn show_app_menu(&mut self, id: String, apps: &Apps) {
        if self.focus_app(&id, apps) {
            self.app_menu = Some(AppCommand::Open);
            self.back_focused = false;
        }
    }

    pub(crate) fn select_app(&mut self, id: String, apps: &Apps) -> Option<AppRequest> {
        self.focus_app(&id, apps).then_some(AppRequest {
            id,
            command: AppCommand::Open,
        })
    }

    fn focus_app(&mut self, id: &str, apps: &Apps) -> bool {
        if self.page != Page::Home || self.app_menu.is_some() {
            return false;
        }
        let Some(index) = app_index(apps, id) else {
            return false;
        };
        self.focus_app_at(index, apps);
        true
    }

    pub(crate) fn reconcile(&mut self, apps: &Apps) {
        if self.apps_only && self.app_focus.is_none() {
            self.focus_app_at(0, apps);
        }
        let Some(focus) = &mut self.app_focus else {
            return;
        };
        if let Some(index) = app_index(apps, &focus.id) {
            focus.index = index;
            if self
                .app_menu
                .is_some_and(|command| !app_commands(apps, &focus.id).contains(&command))
            {
                self.app_menu = Some(AppCommand::Open);
            }
            return;
        }
        if self.app_menu.take().is_some() {
            self.back_focused = self.page.actions().is_empty();
        }
        if apps.registered.is_empty() {
            self.app_focus = None;
            self.apps_focused = false;
        } else {
            focus.index = focus.index.min(apps.registered.len() - 1);
            focus.id.clone_from(&apps.registered[focus.index].id);
        }
    }

    fn app_index(&self) -> usize {
        self.app_focus.as_ref().map_or(0, |focus| focus.index)
    }

    fn focus_app_at(&mut self, index: usize, apps: &Apps) {
        if let Some(app) = apps.registered.get(index) {
            self.apps_focused = true;
            self.app_focus = Some(AppFocus {
                id: app.id.clone(),
                index,
            });
        }
    }

    pub(crate) fn activate(&mut self, action: Action) {
        if action == Action::Back && (self.app_menu.is_some() || self.page != Page::Home) {
            self.back();
            return;
        }
        if self.app_menu.is_some() || !self.action_enabled(action) {
            return;
        }
        let focus_action = match action {
            Action::Audio(AudioAction::Down | AudioAction::Up) => Action::Volume,
            _ => action,
        };
        let Some(focus) = self
            .actions()
            .position(|candidate| candidate == focus_action)
        else {
            return;
        };

        match action {
            Action::Power => self.move_to(Page::Power, Action::Back),
            Action::Settings => self.move_to(Page::Settings, Action::Open(Category::Network)),
            Action::Open(category) => self.move_to(Page::Detail(category), Action::Back),
            Action::AudioOutput => self.move_to(Page::AudioOutput, Action::Back),
            Action::Volume => {}
            Action::Audio(action) => {
                self.focus = focus;
                self.back_focused = false;
                self.device_request = Some(DeviceRequest::Audio(action));
            }
            Action::PowerOption(action) => {
                self.confirm_visit = self.confirm_visit.wrapping_add(1);
                self.move_to(Page::ConfirmPower(action), Action::Back);
            }
            Action::ConfirmPower { action, .. } => {
                self.move_to(Page::Power, Action::PowerOption(action));
                self.device_request = Some(DeviceRequest::Power(action));
            }
            Action::Back => unreachable!(),
        }
    }

    fn back(&mut self) {
        if self.app_menu.take().is_some() {
            self.back_focused = false;
            return;
        }
        if self.picker.is_some() {
            self.close_picker();
            return;
        }
        if self.display_preview {
            if let Some(index) = self.settings_rows.iter().position(|row| row.id == "revert") {
                self.request_settings_row(index);
            }
            self.back_focused = true;
            return;
        }
        match self.page {
            Page::Home => self.apps_focused = false,
            Page::Power => self.move_to(Page::Home, Action::Power),
            Page::ConfirmPower(action) => self.move_to(Page::Power, Action::PowerOption(action)),
            Page::Settings => self.move_to(Page::Home, Action::Settings),
            Page::AudioOutput => self.move_to(Page::Detail(Category::Audio), Action::AudioOutput),
            Page::Detail(category) => self.move_to(Page::Settings, Action::Open(category)),
        }
    }

    fn move_to(&mut self, page: Page, action: Action) {
        if self.settings_page().is_some() || matches!(page, Page::Detail(_) | Page::AudioOutput) {
            self.settings_rows.clear();
            self.picker = None;
            self.settings_focus = None;
            self.settings_anchor = 0;
            self.settings_locked = false;
            self.settings_request = None;
            self.display_preview = false;
            self.settings_visit = self.settings_visit.wrapping_add(1);
        }
        self.page = page;
        self.back_focused = action == Action::Back;
        self.focus = if self.back_focused {
            0
        } else {
            self.actions()
                .position(|candidate| candidate == action)
                .expect("focus must be an action on the page")
        };
        self.apps_focused = false;
        self.app_menu = None;
    }
}

pub(crate) fn view<'a>(
    clock: &'a str,
    navigation: &'a Navigation,
    icons: &'a [Icon],
    apps: &'a Apps,
    app_error: Option<&'a str>,
    device: DeviceView<'a>,
) -> Element<'a, Message> {
    responsive(move |size| {
        let side_inset = (size.width * 0.035).clamp(14.0, 44.0);
        let vertical_inset = vertical_inset(size.height);
        let available = iced::Size::new(
            size.width - 2.0 * side_inset,
            size.height - 2.0 * vertical_inset,
        );
        let app_menu = navigation.app_menu.and_then(|command| {
            let id = &navigation.app_focus.as_ref()?.id;
            let app = apps.registered.get(app_index(apps, id)?)?;
            Some((app, command))
        });
        let split = available.width >= SPLIT.width && available.height >= SPLIT.height;
        let mut metrics = menu_metrics(available.height);
        if split {
            metrics = metrics.split();
        }
        let content = match (navigation.page, app_menu) {
            (Page::Home, Some((app, command))) if !split => menu_page(
                app_action_menu(
                    app,
                    apps,
                    (!navigation.back_focused).then_some(command),
                    metrics,
                ),
                Action::Back.label().into(),
                None,
                navigation.back_focused,
                metrics,
                app_error,
            ),
            (Page::Home, menu) => home(
                (!navigation.apps_only).then(|| {
                    header(
                        clock,
                        (!navigation.apps_focused).then(|| navigation.focused()),
                        icons,
                        available.width,
                        size.width < 540.0,
                    )
                }),
                navigation,
                apps,
                menu.map(|(app, command)| {
                    let focused = (!navigation.back_focused).then_some(command);
                    app_action_menu(app, apps, focused, metrics)
                }),
                app_error,
                available,
                split,
            ),
            (Page::Settings, _) if split => {
                let category = match navigation.actions().nth(navigation.focus) {
                    Some(Action::Open(category)) => category,
                    _ => Category::Network,
                };
                let art = dots::Grid::from_svg(category.icon(), 26)
                    .map(|grid| picture(dots::icon(category.label(), &grid, 230, None)));
                let preview = column![
                    text(category.label()).size(28).color(FOCUS_TEXT),
                    text(category.note()).size(15).color(MUTED),
                    container(column![].extend(art)).center(Fill),
                ]
                .spacing(4);
                settings_split(clock, navigation, metrics, category, preview.into())
            }
            (Page::Settings, _) => {
                let metrics = metrics.grouped();
                menu_page(
                    settings_menu(navigation, metrics),
                    Action::Back.label().into(),
                    None,
                    navigation.back_focused,
                    metrics,
                    None,
                )
            }
            (Page::Detail(Category::Audio), _) => {
                let metrics = metrics.grouped();
                let page = menu_page(
                    audio_menu(navigation, device, metrics, available.height),
                    page_title(navigation, split),
                    split.then(|| Category::Audio.note()),
                    navigation.back_focused,
                    metrics,
                    device_status(device),
                );
                if split {
                    settings_split(clock, navigation, metrics, Category::Audio, page)
                } else {
                    page
                }
            }
            (Page::ConfirmPower(action), _) if split => power_question(action, navigation, device),
            (page @ (Page::Power | Page::ConfirmPower(_)), _) => {
                let metrics = metrics.grouped();
                let content = menu_page(
                    power_menu(page, navigation, device, metrics, available.height),
                    page_title(navigation, split),
                    split.then_some("Nothing happens until you confirm"),
                    navigation.back_focused,
                    metrics,
                    match page {
                        Page::ConfirmPower(_) => None,
                        _ => device_status(device),
                    },
                );
                if split {
                    let power = match navigation.actions().nth(navigation.focus) {
                        Some(Action::PowerOption(power)) if !navigation.back_focused => power,
                        _ => PowerAction::ShutDown,
                    };
                    row![
                        container(content).width(LIST_WIDTH),
                        container(power_art(power, 260)).center(Fill),
                    ]
                    .into()
                } else {
                    content
                }
            }
            (Page::Detail(_) | Page::AudioOutput, _) => {
                let category = match navigation.page {
                    Page::Detail(category) => category,
                    _ => Category::Audio,
                };
                let metrics = metrics.grouped();
                let status = device
                    .settings_error
                    .filter(|error| !error.trim().is_empty())
                    .or(device.settings_busy.then_some("Working…"));
                let page = menu_page(
                    settings_detail(
                        category,
                        navigation,
                        device,
                        metrics,
                        available.height,
                        status.is_some(),
                    ),
                    page_title(navigation, split),
                    split.then(|| match (navigation.page, device.display_preview) {
                        (_, true) => "It goes back by itself if you don’t choose",
                        (Page::AudioOutput, _) => "Where sound plays",
                        _ if navigation.picker.is_some() => "You get 15 seconds to keep a change",
                        _ => category.note(),
                    }),
                    navigation.back_focused,
                    metrics,
                    status,
                );
                if split {
                    settings_split(clock, navigation, metrics, category, page)
                } else {
                    page
                }
            }
        };

        container(content)
            .width(Fill)
            .height(Fill)
            .padding([vertical_inset, side_inset])
            .style(|_| container::Style::default().background(BACKGROUND))
            .into()
    })
    .into()
}

/// Home at a comfortable size in the middle of a large display.
pub(crate) fn on_desktop(home: Element<'_, Message>) -> Element<'_, Message> {
    container(container(home).max_width(1280).max_height(860))
        .center(Fill)
        .style(|_| container::Style::default().background(BACKGROUND))
        .into()
}

fn vertical_inset(height: f32) -> f32 {
    (height * 0.035).clamp(10.0, 44.0)
}

fn home<'a>(
    header: Option<Element<'a, Message>>,
    navigation: &Navigation,
    apps: &'a Apps,
    menu: Option<Element<'a, Message>>,
    app_error: Option<&'a str>,
    available: iced::Size,
    split: bool,
) -> Element<'a, Message> {
    let compact = available.height < 460.0;
    let list = app_list(navigation, apps, available.height, compact, menu.is_some());
    if !split {
        return column![]
            .extend(header)
            .push(list)
            .spacing(home_gap(compact))
            .width(Fill)
            .extend(app_error.map(app_error_note))
            .into();
    }
    let beside: Element<'_, Message> = if let Some(menu) = menu {
        container(container(menu).width(360))
            .padding(iced::Padding::ZERO.left(90))
            .into()
    } else {
        let art = apps.registered.get(navigation.app_index()).and_then(|app| {
            let art = app_art::get(app.icon.as_deref());
            Some(picture(dots::icon(
                &app.id,
                art.grid.as_deref()?,
                400,
                app.color,
            )))
        });
        container(column![].extend(art)).center_x(Fill).into()
    };
    let content = column![]
        .extend(header)
        .push(row![container(list).width(LIST_WIDTH), beside].width(Fill))
        .spacing(home_gap(compact))
        .width(Fill);
    // Problems drop from the top, where the overlay speaks.
    stack![content]
        .extend(app_error.map(|error| {
            let plate = container(text(error).size(18).color(FOCUS_TEXT))
                .padding([8, 16])
                .style(|_| plate_style(14.0));
            let mark = container(picture(dots::failed()))
                .padding(2)
                .style(|_| plate_style(13.0));
            container(
                column![mark, plate]
                    .spacing(8)
                    .align_x(iced::Alignment::Center),
            )
            .center_x(Fill)
            .into()
        }))
        .into()
}

fn app_error_note(error: &str) -> Element<'_, Message> {
    let working = error.ends_with('…');
    container(
        row![
            if working { activity() } else { mark(FAILED) },
            text(error)
                .size(16)
                .color(TEXT)
                .wrapping(text::Wrapping::None),
        ]
        .spacing(10)
        .align_y(iced::Alignment::Center),
    )
    .center_y(APP_ERROR_HEIGHT)
    .clip(true)
    .into()
}

/// The same note, lined up with the words in a menu's rows.
fn menu_note(note: &str) -> Element<'_, Message> {
    container(app_error_note(note)).padding([0, 23]).into()
}

fn home_gap(compact: bool) -> u32 {
    if compact { 12 } else { 46 }
}

/// Heights of a row, the focused row and the pager.
fn list_metrics(compact: bool) -> (u32, u32, u32) {
    if compact { (38, 44, 28) } else { (70, 90, 32) }
}

/// How many apps fit under the header with room left for the pager and an error.
fn list_capacity(available_height: f32, compact: bool, apps_only: bool) -> usize {
    let (row, focused, pager) = list_metrics(compact);
    let header = if apps_only {
        0
    } else {
        header_metrics(compact).0 + home_gap(compact)
    };
    let used = header + home_gap(compact) + APP_ERROR_HEIGHT + pager + PAGER_GAP + focused;
    1 + ((available_height as u32).saturating_sub(used) / row) as usize
}

fn app_list<'a>(
    navigation: &Navigation,
    apps: &'a Apps,
    available_height: f32,
    compact: bool,
    menu_open: bool,
) -> Element<'a, Message> {
    let len = apps.registered.len();
    if len == 0 {
        return text("No apps registered.").size(17).color(MUTED).into();
    }
    let index = navigation.app_index();
    let window = list_window(
        list_capacity(available_height, compact, navigation.apps_only),
        len,
        index,
    );
    let (_, _, pager_height) = list_metrics(compact);
    let pager = (window.len() < len).then(|| {
        row![
            Space::new().width(Fill),
            text(format!("{}–{} of {len}", window.start + 1, window.end))
                .size(14)
                .color(MUTED),
            list_arrow(
                PREVIOUS_ICON,
                "Previous apps",
                window.start.checked_sub(1),
                pager_height,
            ),
            list_arrow(
                CHEVRON_ICON,
                "Next apps",
                (window.end < len).then_some(window.end),
                pager_height,
            ),
        ]
        .align_y(iced::Alignment::Center)
        .height(pager_height)
        .spacing(6)
        .width(Fill)
    });
    let mut rows = column![].width(Fill);
    for entry in window {
        let app = &apps.registered[entry];
        let current = entry == index;
        // Left from the menu comes back to its app, so the app shows that focus.
        let focused = navigation.apps_focused && current && (!menu_open || navigation.back_focused);
        rows = rows.push(app_row(
            app,
            running(apps, &app.id),
            focused,
            current && navigation.apps_focused,
            compact,
            menu_open,
        ));
    }
    column![]
        .spacing(PAGER_GAP)
        .width(Fill)
        .extend(pager.map(Element::from))
        .push(rows)
        .into()
}

fn list_window(capacity: usize, len: usize, index: usize) -> Range<usize> {
    let shown = capacity.max(1).min(len);
    let start = index.saturating_sub(shown / 2).min(len - shown);
    start..start + shown
}

fn app_row<'a>(
    app: &'a Registered,
    running: bool,
    focused: bool,
    current: bool,
    compact: bool,
    menu_open: bool,
) -> Element<'a, Message> {
    let (row_height, focused_height, _) = list_metrics(compact);
    let height = if current { focused_height } else { row_height };
    let (icon_size, label_size) = match (compact, current) {
        (true, _) => (24, 18),
        (false, true) => (52, 28),
        (false, false) => (34, 21),
    };
    let icon = app_icon(app_art::get(app.icon.as_deref()).graphic, icon_size);
    let label = text(card_label(&app.name))
        .size(label_size)
        .color(if current { FOCUS_TEXT } else { MUTED })
        .wrapping(text::Wrapping::None);
    let content = row![
        container(plated(
            row![icon, label]
                .spacing(18)
                .align_y(iced::Alignment::Center)
                .into(),
            focused,
        ))
        .width(Fill)
        .clip(true),
    ]
    .extend(running.then(|| mark(SYSTEM)))
    .spacing(12)
    .align_y(iced::Alignment::Center);
    let message = if menu_open {
        Message::Clicked(Action::Back)
    } else {
        Message::AppSelected(app.id.clone())
    };
    mouse_area(menu_control(message, focused, content.into(), height))
        .on_right_press(Message::AppMenu(app.id.clone()))
        .into()
}

pub(crate) fn app_icon<M: 'static>(graphic: Graphic, size: u32) -> Element<'static, M> {
    match graphic {
        Graphic::Svg(handle) => svg(handle).width(size).height(size).into(),
        Graphic::Raster(handle) => image(handle).width(size).height(size).into(),
        Graphic::Fallback => symbol(APPS_ICON, size, MUTED),
    }
}

fn app_action_menu<'a>(
    app: &'a Registered,
    apps: &Apps,
    focused: Option<AppCommand>,
    metrics: MenuMetrics,
) -> Element<'a, Message> {
    let name = card_label(&app.name);
    let title: Element<'_, Message> = if metrics.split {
        let state = if running(apps, &app.id) {
            "is open"
        } else {
            "isn’t open"
        };
        container(text(format!("{name} {state}")).size(15).color(MUTED))
            .padding([0, 20])
            .into()
    } else {
        let glyph = app_icon(
            app_art::get(app.icon.as_deref()).graphic,
            metrics.title_height,
        );
        let name = text(name)
            .size(metrics.title_size)
            .color(FOCUS_TEXT)
            .wrapping(text::Wrapping::None);
        row![glyph, container(name).width(Fill).clip(true)]
            .align_y(iced::Alignment::Center)
            .height(metrics.title_height)
            .spacing(14)
            .width(Fill)
            .into()
    };

    let mut items = column![].spacing(metrics.row_gap).width(Fill);
    for &command in app_commands(apps, &app.id) {
        let selected = Some(command) == focused;
        let icon = match command {
            AppCommand::Open => CHEVRON_ICON,
            AppCommand::Close => CLOSE_ICON,
            AppCommand::Relaunch => RESTART_ICON,
        };
        let content = menu_row(
            symbol(icon, metrics.glyph_size(), control_text(selected)),
            text(command.label()).size(metrics.label_size()).into(),
            None,
            selected,
        );
        items = items.push(menu_control(
            Message::Remote(Input::AppMenuCommand(command)),
            selected,
            content,
            metrics.row_height,
        ));
    }
    column![title, items]
        .spacing(metrics.section_gap)
        .width(Fill)
        .into()
}

fn card_label(name: &str) -> Cow<'_, str> {
    let limit = name.char_indices().nth(100).map(|(index, _)| index);
    let prefix = &name[..limit.unwrap_or(name.len())];
    if limit.is_some() || prefix.chars().any(char::is_control) {
        let mut label: String = prefix
            .chars()
            .map(|ch| if ch.is_control() { ' ' } else { ch })
            .collect();
        if limit.is_some() {
            label.push('…');
        }
        Cow::Owned(label)
    } else {
        Cow::Borrowed(name)
    }
}

fn list_arrow(
    icon: &'static [u8],
    label: &'static str,
    index: Option<usize>,
    size: u32,
) -> Element<'static, Message> {
    let icon_color = if index.is_some() { MUTED } else { INACTIVE };
    let control = button(container(symbol(icon, 16, icon_color)).center(Fill))
        .width(size)
        .height(size)
        .padding(0)
        .on_press_maybe(index.map(|index| Message::Remote(Input::AppPage(index))))
        .style(|_, status| control_style(false, status));
    hint_tooltip(control.into(), text(label).size(15).into())
}

fn header<'a>(
    clock: &'a str,
    focused: Option<Action>,
    icons: &'a [Icon],
    width: f32,
    compact: bool,
) -> Element<'a, Message> {
    let (target, clock_size, tray_cell) = header_metrics(compact);
    let time: Element<'_, Message> = if compact {
        text(clock).size(clock_size).color(FOCUS_TEXT).into()
    } else {
        dot_clock(clock, clock_size)
    };
    let mut header = row![time, Space::new().width(Fill)];
    if let Some(tray) = status_tray(
        icons,
        tray_capacity(width, target, clock_size, tray_cell),
        tray_cell,
    ) {
        header = header.push(tray);
    }
    header
        .push(header_control(
            Action::Settings,
            focused,
            SETTINGS_ICON,
            target,
        ))
        .push(header_control(Action::Power, focused, POWER_ICON, target))
        .spacing(HEADER_GAP)
        .align_y(iced::Alignment::Center)
        .width(Fill)
        .into()
}

fn dot_clock(clock: &str, height: u32) -> Element<'_, Message> {
    let (time, half) = clock.split_once(' ').unwrap_or((clock, ""));
    row![
        picture(dots::digits(time, height)),
        text(half).size(15).color(MUTED),
    ]
    .spacing(4)
    .align_y(iced::Alignment::End)
    .into()
}

fn header_metrics(compact: bool) -> (u32, u32, u32) {
    if compact { (48, 21, 26) } else { (56, 46, 32) }
}

fn tray_capacity(width: f32, target: u32, clock_size: u32, cell: u32) -> usize {
    // Reserve room for the widest clock, both controls and the header gaps.
    let available = width - 5.0 * clock_size as f32 - (2 * target + 4 * HEADER_GAP) as f32;
    ((available + TRAY_GAP as f32) / (cell + TRAY_GAP) as f32) as usize
}

fn status_tray(icons: &[Icon], capacity: usize, cell: u32) -> Option<Element<'_, Message>> {
    if icons.is_empty() || capacity == 0 {
        return None;
    }

    let overflow = icons.len() > capacity;
    let visible = icons.len().min(capacity - usize::from(overflow));
    let mut tray = row![].spacing(TRAY_GAP).align_y(iced::Alignment::Center);
    for icon in &icons[..visible] {
        let size = cell - 6;
        let graphic = match &icon.graphic {
            Graphic::Svg(handle) => svg(handle.clone()).width(size).height(size).into(),
            Graphic::Raster(handle) => image(handle.clone()).width(size).height(size).into(),
            Graphic::Fallback => symbol(STATUS_ICON, size, MUTED),
        };
        let item = container(graphic).center(cell);
        if icon.title.is_empty() {
            tray = tray.push(item);
        } else {
            tray = tray.push(hint_tooltip(item.into(), text(&icon.title).size(15).into()));
        }
    }
    if overflow {
        tray = tray.push(hint_tooltip(
            container(text("…").size(20).color(MUTED))
                .center(cell)
                .into(),
            text(format!("{} more status icons", icons.len() - visible))
                .size(15)
                .into(),
        ));
    }

    Some(tray.into())
}

pub(crate) fn symbol<M: 'static>(
    icon: &'static [u8],
    size: u32,
    color: Color,
) -> Element<'static, M> {
    svg(svg::Handle::from_memory(icon))
        .width(size)
        .height(size)
        .style(move |_, _| svg::Style { color: Some(color) })
        .into()
}

fn header_control(
    action: Action,
    focused: Option<Action>,
    icon: &'static [u8],
    target: u32,
) -> Element<'static, Message> {
    let focused = Some(action) == focused;
    let color = if focused { FOCUS_TEXT } else { MUTED };
    let glyph = plated_by(symbol(icon, 24, color), focused, 6);
    let control = button(container(glyph).center(Fill))
        .width(Fill)
        .height(Fill)
        .padding(0)
        .on_press(Message::Clicked(action))
        .style(move |_, status| control_style(focused, status));

    hint_tooltip(
        container(lit(
            control.into(),
            focused.then(|| dots::patch(target, target)),
            target,
        ))
        .width(target)
        .into(),
        text(action.label()).size(15).into(),
    )
}

fn hint_tooltip<'a>(
    content: Element<'a, Message>,
    label: Element<'a, Message>,
) -> Element<'a, Message> {
    tooltip(content, label, tooltip::Position::Bottom)
        .gap(8)
        .style(|_| plate_style(8.0))
        .into()
}

fn menu_page<'a>(
    body: Element<'a, Message>,
    title: Cow<'a, str>,
    note: Option<&'static str>,
    back_focused: bool,
    metrics: MenuMetrics,
    status: Option<&'a str>,
) -> Element<'a, Message> {
    let mut content = column![].width(if metrics.split { Fill } else { 680.into() });
    if let Some(note) = note {
        content = content.push(
            container(text(note).size(15).color(MUTED))
                .center_y(BREADCRUMB_HEIGHT)
                .padding([0, 23]),
        );
    }
    let content = content
        .push(body)
        .extend(status.map(menu_note))
        .spacing(metrics.section_gap);
    column![
        back_control(title, back_focused, metrics),
        container(content).center_x(Fill),
    ]
    .width(Fill)
    .spacing(metrics.nav_gap)
    .into()
}

fn page_title(navigation: &Navigation, split: bool) -> Cow<'_, str> {
    if !split {
        return Action::Back.label().into();
    }
    if navigation.display_preview {
        return "Keep this change?".into();
    }
    if let Some((_, parent)) = navigation.picker_row() {
        return card_label(&parent.label);
    }
    match navigation.page {
        Page::Detail(category) => category.label(),
        Page::AudioOutput => Action::AudioOutput.label(),
        Page::Power | Page::ConfirmPower(_) => "Power",
        Page::Home | Page::Settings => "Settings",
    }
    .into()
}

/// The settings categories on the left, and `pane` for the open one.
fn settings_split<'a>(
    clock: &'a str,
    navigation: &Navigation,
    metrics: MenuMetrics,
    category: Category,
    pane: Element<'a, Message>,
) -> Element<'a, Message> {
    let choosing = navigation.page == Page::Settings;
    let mut rail = column![
        container(dot_clock(clock, 32)).padding([0, 12]),
        Space::new().height(30),
        back_control(
            "Settings".into(),
            choosing && navigation.back_focused,
            metrics
        ),
        Space::new().height(12),
    ]
    .spacing(metrics.row_gap)
    .width(RAIL_WIDTH);
    for &action in Page::Settings.actions() {
        let Action::Open(entry) = action else {
            unreachable!()
        };
        let open = entry == category;
        let selected = choosing && navigation.focused() == action;
        let color = if open { FOCUS_TEXT } else { MUTED };
        let content = menu_row(
            symbol(entry.icon(), 24, color),
            text(entry.label()).size(19).color(color).into(),
            (open && !choosing).then(|| mark(YOU)),
            selected,
        );
        rail = rail.push(if choosing {
            menu_control(
                Message::Clicked(action),
                selected,
                content,
                metrics.row_height,
            )
        } else {
            inert_row(content, metrics.row_height, false)
        });
    }
    let divider = container(Space::new())
        .width(1)
        .height(Fill)
        .style(|_| container::Style::default().background(HAIRLINE));
    row![rail, divider, container(pane).width(Fill)]
        .spacing(36)
        .height(Fill)
        .into()
}

fn back_control<'a>(
    title: Cow<'a, str>,
    focused: bool,
    metrics: MenuMetrics,
) -> Element<'a, Message> {
    let size = if metrics.split { 26 } else { 17 };
    let content = row![
        symbol(BACK_ICON, 20, if focused { FOCUS_TEXT } else { MUTED }),
        text(title)
            .size(size)
            .color(control_text(focused || metrics.split))
            .wrapping(text::Wrapping::None),
    ]
    .align_y(iced::Alignment::Center)
    .spacing(10);
    menu_control(
        Message::Clicked(Action::Back),
        focused,
        plated(content.into(), focused),
        metrics.back_height,
    )
}

fn settings_menu(navigation: &Navigation, metrics: MenuMetrics) -> Element<'static, Message> {
    let mut items = column![].spacing(metrics.row_gap).width(Fill);
    for (index, &action) in Page::Settings.actions().iter().enumerate() {
        if let Some(group) = match index {
            0 => Some("Connectivity"),
            2 => Some("Device"),
            _ => None,
        } {
            items = items.push(group_title(group, metrics));
        }
        let Action::Open(category) = action else {
            unreachable!()
        };
        let selected = action == navigation.focused();
        let color = control_text(selected);
        let item = menu_row(
            symbol(category.icon(), metrics.glyph_size(), color),
            text(action.label()).size(metrics.label_size()).into(),
            Some(symbol(CHEVRON_ICON, 18, color)),
            selected,
        );
        items = items.push(menu_control(
            Message::Clicked(action),
            selected,
            item,
            metrics.row_height,
        ));
    }

    column![menu_heading("Settings", None, metrics), items]
        .width(Fill)
        .spacing(metrics.section_gap)
        .into()
}

fn group_title(group: &'static str, metrics: MenuMetrics) -> Element<'static, Message> {
    container(
        text(group)
            .size(if metrics.split { 15 } else { 13 })
            .color(MUTED),
    )
    .height(metrics.group_height())
    .align_y(iced::alignment::Vertical::Bottom)
    .padding([0, 23])
    .into()
}

fn detail_heading(
    category: Category,
    metrics: MenuMetrics,
    show_title: bool,
) -> iced::widget::Column<'static, Message> {
    if !show_title {
        let path = match category {
            Category::Network => "Settings / Wi-Fi / Network",
            Category::Bluetooth => "Settings / Bluetooth",
            Category::Display => "Settings / Display",
            Category::Audio => "Settings / Audio",
            Category::Update => "Settings / Update",
        };
        menu_heading(path, None, metrics)
    } else {
        menu_heading("Settings", Some(category.label().into()), metrics)
    }
}

fn settings_detail<'a>(
    category: Category,
    navigation: &'a Navigation,
    device: DeviceView<'a>,
    metrics: MenuMetrics,
    available_height: f32,
    has_status: bool,
) -> Element<'a, Message> {
    if let Some((picker, parent)) = navigation.picker_row() {
        return display_picker(
            navigation,
            picker,
            parent,
            metrics,
            available_height,
            has_status,
        );
    }
    let show_title = metrics.row_height >= 36;
    let header = if navigation.page == Page::AudioOutput {
        if show_title {
            menu_heading("Settings / Audio", Some("Output Device".into()), metrics)
        } else {
            menu_heading("Audio / Output Device", None, metrics)
        }
    } else {
        detail_heading(category, metrics, show_title)
    };
    let rows = device.settings_rows;
    let mut body = column![header].width(Fill).spacing(metrics.section_gap);
    if device.display_preview {
        body = body.push(if metrics.split {
            let seconds = rows
                .first()
                .and_then(|row| row.value.split_whitespace().next())
                .unwrap_or_default();
            container(picture(dots::digits(seconds, COUNTDOWN_HEIGHT)))
                .padding([0, 20])
                .into()
        } else {
            app_error_note("Keep the preview, or go Back to revert.")
        });
    }
    if rows.is_empty() {
        return if has_status {
            body.into()
        } else {
            body.push(menu_note("No settings available.")).into()
        };
    }

    let budget = (available_height as u32).saturating_sub(
        metrics.back_height
            + metrics.nav_gap
            + metrics.heading_height(show_title)
            + metrics.section_gap
            + u32::from(device.display_preview)
                * (if metrics.split {
                    COUNTDOWN_HEIGHT
                } else {
                    APP_ERROR_HEIGHT
                } + metrics.section_gap)
            + u32::from(has_status) * (APP_ERROR_HEIGHT + metrics.section_gap),
    );
    let window = settings_window(rows, navigation.settings_anchor, metrics, budget);
    let visit = navigation.settings_visit;
    let mut items = column![].spacing(metrics.row_gap).width(Fill);
    let mut group = None;
    for index in window.clone() {
        let entry = &rows[index];
        if group != Some(entry.group) {
            items = items.push(group_title(entry.group, metrics));
            group = Some(entry.group);
        }
        let selected = navigation.settings_focus == Some(index) && !navigation.back_focused;
        let enabled =
            entry.enabled && !device.settings_busy && navigation.settings_row_enabled(index);
        let content = settings_value(&entry.label, &entry.value, metrics, selected, enabled);
        let content = if entry.choices.is_empty() {
            content
        } else {
            row![content, symbol(CHEVRON_ICON, 18, control_text(selected))]
                .spacing(8)
                .align_y(iced::Alignment::Center)
                .into()
        };
        items = items.push(settings_control(
            visit,
            &entry.id,
            enabled,
            selected,
            content,
            metrics.row_height,
        ));
    }
    body = body.push(items);
    if window.len() < rows.len() {
        let browse_row = (navigation.back_focused && !device.display_preview)
            .then_some(navigation.settings_anchor);
        body = body.push(settings_pager(
            window,
            rows.len(),
            visit,
            !device.display_preview,
            browse_row,
        ));
    }
    body.into()
}

fn settings_control<'a>(
    visit: u64,
    id: &str,
    enabled: bool,
    selected: bool,
    content: Element<'a, Message>,
    height: u32,
) -> Element<'a, Message> {
    let control = mouse_area(inert_row(content, height, selected));
    // Resolve the ID on press so a release after a poll cannot activate a different row.
    if enabled {
        control
            .on_press(Message::SettingsSelected(format!("{visit}:{id}")))
            .interaction(iced::mouse::Interaction::Pointer)
            .into()
    } else {
        control.into()
    }
}

const SETTINGS_PAGER_HEIGHT: u32 = 28;

fn display_picker<'a>(
    navigation: &Navigation,
    picker: &Picker,
    parent: &'a SettingsRow,
    metrics: MenuMetrics,
    available_height: f32,
    has_status: bool,
) -> Element<'a, Message> {
    let title = card_label(&parent.label);
    let header = menu_heading("Settings / Display", Some(title), metrics);
    let budget = picker_budget(available_height, metrics, has_status);
    let choices = &parent.choices;
    let anchor = choices
        .iter()
        .position(|choice| Some(&choice.id) == picker.focus.as_ref())
        .or_else(|| choices.iter().position(|choice| choice.current))
        .unwrap_or(0);
    let window = picker_window(choices.len(), anchor, budget, metrics);
    let mut items = column![].spacing(metrics.row_gap).width(Fill);
    let visit = navigation.settings_visit;
    for index in window.clone() {
        let choice = &choices[index];
        let selected = !navigation.back_focused && Some(&choice.id) == picker.focus.as_ref();
        let enabled = !navigation.settings_locked && parent.enabled;
        let content = settings_value(
            &choice.label,
            if choice.current { "Current" } else { "" },
            metrics,
            selected,
            enabled,
        );
        items = items.push(settings_control(
            visit,
            &choice.id,
            enabled,
            selected,
            content,
            metrics.row_height,
        ));
    }
    let mut body = column![header, items]
        .spacing(metrics.section_gap)
        .width(Fill);
    if window.len() < choices.len() {
        body = body.push(settings_pager(window, choices.len(), visit, false, None));
    }
    body.into()
}

fn picker_budget(available_height: f32, metrics: MenuMetrics, has_status: bool) -> u32 {
    (available_height as u32).saturating_sub(
        metrics.back_height
            + metrics.nav_gap
            + metrics.heading_height(true)
            + metrics.section_gap
            + u32::from(has_status) * (APP_ERROR_HEIGHT + metrics.section_gap),
    )
}

fn picker_window(len: usize, anchor: usize, budget: u32, metrics: MenuMetrics) -> Range<usize> {
    let capacity = |budget: u32| {
        ((budget + metrics.row_gap) / (metrics.row_height + metrics.row_gap)) as usize
    };
    if len <= capacity(budget) {
        return 0..len;
    }
    let shown = capacity(budget.saturating_sub(SETTINGS_PAGER_HEIGHT + metrics.section_gap)).max(1);
    let start = anchor.min(len - 1) / shown * shown;
    start..(start + shown).min(len)
}

fn settings_window(
    rows: &[SettingsRow],
    anchor: usize,
    metrics: MenuMetrics,
    budget: u32,
) -> Range<usize> {
    let full = settings_page_end(rows, 0, metrics, budget);
    if full == rows.len() {
        return 0..full;
    }
    let budget = budget.saturating_sub(SETTINGS_PAGER_HEIGHT + metrics.section_gap);
    let anchor = anchor.min(rows.len() - 1);
    let mut start = 0;
    loop {
        let end = settings_page_end(rows, start, metrics, budget).max(start + 1);
        if end > anchor {
            return start..end;
        }
        start = end;
    }
}

fn settings_page_end(
    rows: &[SettingsRow],
    start: usize,
    metrics: MenuMetrics,
    mut budget: u32,
) -> usize {
    let mut group = None;
    for (index, entry) in rows.iter().enumerate().skip(start) {
        let cost = metrics.row_height
            + u32::from(index > start) * metrics.row_gap
            + u32::from(group != Some(entry.group)) * (metrics.group_height() + metrics.row_gap);
        if cost > budget {
            return index;
        }
        budget -= cost;
        group = Some(entry.group);
    }
    rows.len()
}

fn settings_pager(
    window: Range<usize>,
    len: usize,
    visit: u64,
    can_browse: bool,
    browse_row: Option<usize>,
) -> Element<'static, Message> {
    let arrow = |icon, label, index: Option<usize>| {
        let glyph = symbol(icon, 16, if index.is_some() { MUTED } else { INACTIVE });
        let control = button(container(glyph).center(Fill))
            .width(SETTINGS_PAGER_HEIGHT)
            .height(SETTINGS_PAGER_HEIGHT)
            .padding(0)
            .on_press_maybe(
                index.map(|index| Message::Remote(Input::SettingsWindow { visit, index })),
            )
            .style(|_, status| control_style(false, status));
        hint_tooltip(control.into(), text(label).size(15).into())
    };
    let hint = if can_browse {
        "Focus Back, then ↑↓ to browse"
    } else {
        ""
    };
    let position = browse_row.map_or_else(
        || format!("{}–{} of {len}", window.start + 1, window.end),
        |index| format!("Row {} of {len}", index + 1),
    );
    row![
        container(
            text(hint)
                .size(13)
                .color(MUTED)
                .wrapping(text::Wrapping::None)
        )
        .width(Fill)
        .clip(true),
        text(position).size(14).color(MUTED),
        arrow(
            PREVIOUS_ICON,
            "Previous settings",
            window.start.checked_sub(1)
        ),
        arrow(
            CHEVRON_ICON,
            "Next settings",
            (window.end < len).then_some(window.end)
        ),
    ]
    .spacing(6)
    .align_y(iced::Alignment::Center)
    .height(SETTINGS_PAGER_HEIGHT)
    .into()
}

fn settings_value<'a>(
    label: &'a str,
    value: &str,
    metrics: MenuMetrics,
    focused: bool,
    enabled: bool,
) -> Element<'a, Message> {
    let color = match (focused, enabled) {
        (true, _) => FOCUS_TEXT,
        (false, true) => TEXT,
        (false, false) => MUTED,
    };
    let label = card_label(label);
    let clipped = container(plated(
        text(label.clone())
            .size(metrics.label_size())
            .color(color)
            .wrapping(text::Wrapping::None)
            .into(),
        focused,
    ))
    .width(Length::FillPortion(if value.is_empty() { 1 } else { 3 }))
    .clip(true);
    let mut content = row![hint_tooltip(
        clipped.into(),
        container(text(label).size(15)).max_width(280).into(),
    )]
    .spacing(10)
    .width(Fill)
    .align_y(iced::Alignment::Center);
    if !value.is_empty() {
        let live = value.to_ascii_lowercase().starts_with("connected") || value == "Current";
        let value = card_label(value).into_owned();
        let clipped = container(
            text(value.clone())
                .size(if metrics.split { 17 } else { 15 })
                .color(MUTED)
                .wrapping(text::Wrapping::None)
                .align_x(iced::alignment::Horizontal::Right),
        )
        .width(Length::FillPortion(2))
        .clip(true)
        .align_x(iced::alignment::Horizontal::Right);
        content = content
            .push(hint_tooltip(
                clipped.into(),
                container(text(value).size(15)).max_width(280).into(),
            ))
            .extend(live.then(|| mark(SYSTEM)));
    }
    content.into()
}

/// The split layout names the page in its Back control instead.
fn menu_heading<'a>(
    path: &'static str,
    title: Option<Cow<'a, str>>,
    metrics: MenuMetrics,
) -> iced::widget::Column<'a, Message> {
    if metrics.split {
        return column![];
    }
    let mut header =
        column![container(text(path).size(14).color(MUTED)).center_y(BREADCRUMB_HEIGHT)]
            .padding([0, 20])
            .spacing(MENU_HEADING_GAP);
    if let Some(title) = title {
        header = header.push(
            container(text(title).size(metrics.title_size).color(FOCUS_TEXT))
                .center_y(metrics.title_height),
        );
    }
    header
}

fn audio_menu<'a>(
    navigation: &Navigation,
    device: DeviceView<'a>,
    metrics: MenuMetrics,
    available_height: f32,
) -> Element<'a, Message> {
    let available = device.audio.is_some();
    let enabled = available && !device.busy;
    let output = device
        .audio
        .map_or("Unavailable", |audio| audio.output.as_str());
    let volume = device
        .audio
        .map_or_else(|| "—".into(), |audio| format!("{}%", audio.percent));
    let muted = device.audio.is_some_and(|audio| audio.muted);
    let mute_state = if !available {
        ""
    } else if muted {
        "Muted"
    } else {
        "Unmuted"
    };
    let volume_focused = navigation.focused() == Action::Volume;
    let mute_action = Action::Audio(AudioAction::ToggleMute);
    let mute_focused = navigation.focused() == mute_action;
    let mute = settings_value(
        if muted { "Unmute" } else { mute_action.label() },
        mute_state,
        metrics,
        mute_focused,
        enabled,
    );
    let items = column![
        group_title("Level", metrics),
        inert_row(
            row![
                settings_value(
                    Action::Volume.label(),
                    &volume,
                    metrics,
                    volume_focused,
                    enabled,
                ),
                picture(dots::meter(device.audio.map_or(0, |audio| if muted {
                    0
                } else {
                    audio.percent
                }),)),
                volume_button(AudioAction::Down, "−", enabled, metrics),
                volume_button(AudioAction::Up, "+", enabled, metrics),
            ]
            .spacing(14)
            .align_y(iced::Alignment::Center)
            .into(),
            metrics.row_height,
            volume_focused,
        ),
        if enabled {
            menu_control(
                Message::Clicked(mute_action),
                mute_focused,
                mute,
                metrics.row_height,
            )
        } else {
            inert_row(mute, metrics.row_height, mute_focused)
        },
        group_title("Output", metrics),
        menu_control(
            Message::Clicked(Action::AudioOutput),
            navigation.focused() == Action::AudioOutput,
            settings_value(
                Action::AudioOutput.label(),
                output,
                metrics,
                navigation.focused() == Action::AudioOutput,
                true
            ),
            metrics.row_height,
        ),
    ]
    .spacing(metrics.row_gap)
    .width(Fill);
    let show_title =
        metrics.audio_height(true, device_status(device).is_some()) as f32 <= available_height;
    mouse_area(
        column![detail_heading(Category::Audio, metrics, show_title), items]
            .width(Fill)
            .spacing(metrics.section_gap),
    )
    .into()
}

fn volume_button(
    action: AudioAction,
    sign: &'static str,
    enabled: bool,
    metrics: MenuMetrics,
) -> Element<'static, Message> {
    let action = Action::Audio(action);
    let sign = text(sign)
        .size(21)
        .color(if enabled { TEXT } else { INACTIVE });
    let control = button(container(sign).center(Fill))
        .width(metrics.row_height)
        .height(metrics.row_height - 4)
        .padding(0)
        .on_press_maybe(enabled.then_some(Message::Clicked(action)))
        .style(|_, status| control_style(false, status));
    hint_tooltip(control.into(), text(action.label()).size(15).into())
}

fn power_menu<'a>(
    page: Page,
    navigation: &Navigation,
    device: DeviceView<'a>,
    metrics: MenuMetrics,
    available_height: f32,
) -> Element<'a, Message> {
    let show_title = available_height >= metrics.power_confirmation_height(true) as f32;
    let separate_confirm_target =
        available_height >= metrics.power_confirmation_height(show_title) as f32;
    let title = show_title.then(|| match page {
        Page::Power => "Power".into(),
        Page::ConfirmPower(action) => format!("{}?", power_label(action)).into(),
        _ => unreachable!(),
    });
    let header = menu_heading("Power", title, metrics);

    let group = if matches!(page, Page::ConfirmPower(_)) {
        "Confirmation"
    } else {
        "Power actions"
    };
    let mut items = column![group_title(group, metrics)]
        .spacing(metrics.row_gap)
        .width(Fill);
    for action in navigation.actions() {
        let (icon, label, available, chevron) = match action {
            Action::PowerOption(power) => (
                power_icon(power),
                power_label(power),
                device.power.allows(power),
                true,
            ),
            Action::ConfirmPower { action: power, .. } => (
                power_icon(power),
                power_label(power),
                device.power.allows(power),
                false,
            ),
            _ => unreachable!(),
        };
        let pointer_ready = !matches!(action, Action::ConfirmPower { .. })
            || separate_confirm_target
            || navigation.focused() == action;
        let enabled = available && !device.busy && pointer_ready;
        let selected = navigation.focused() == action;
        let color = if enabled {
            control_text(selected)
        } else {
            INACTIVE
        };
        let tail = if !available {
            Some(text("Unavailable").size(15).color(INACTIVE).into())
        } else {
            (enabled && chevron).then(|| symbol(CHEVRON_ICON, 18, color))
        };
        let content = menu_row(
            symbol(icon, metrics.glyph_size(), color),
            text(label).size(metrics.label_size()).color(color).into(),
            tail,
            selected,
        );
        let item = if enabled {
            menu_control(
                Message::Clicked(action),
                selected,
                content,
                metrics.row_height,
            )
        } else {
            inert_row(content, metrics.row_height, selected)
        };
        items = items.push(item);
    }

    let body = column![header].width(Fill).spacing(metrics.section_gap);
    if let Page::ConfirmPower(action) = page {
        let warning = if separate_confirm_target || !navigation.back_focused {
            format!(
                "Select {} to continue, or Back to cancel.",
                power_label(action)
            )
        } else {
            "Press Right to focus the action. Back cancels.".into()
        };
        let mut warning = column![text(warning).size(17).color(MUTED)].spacing(metrics.section_gap);
        if let Some(status) = device_status(device) {
            warning = warning.push(app_error_note(status));
        }
        let mut warning = container(warning).width(Fill);
        if separate_confirm_target {
            warning = warning.height(metrics.grouped_rows_height(POWER_OPTIONS.len() as u32, 1));
        }
        // A second click on any of the original power rows must not confirm.
        // The distinct widget also drops a press inherited from the power list.
        mouse_area(body.push(warning).push(items)).into()
    } else {
        body.push(items).into()
    }
}

fn power_art(action: PowerAction, size: u32) -> Element<'static, Message> {
    match dots::Grid::from_svg(power_icon(action), 26) {
        Some(grid) => picture(dots::icon(power_label(action), &grid, size, None)),
        None => Space::new().into(),
    }
}

/// Asks before a power action. It sits away from the power list, so a second
/// click there cannot confirm.
fn power_question<'a>(
    action: PowerAction,
    navigation: &Navigation,
    device: DeviceView<'a>,
) -> Element<'a, Message> {
    let detail = match action {
        PowerAction::Sleep => "Apps stay open until you wake it",
        PowerAction::Restart | PowerAction::ShutDown => "Open apps will close",
    };
    let choice = |target: Action, label: &'static str, enabled: bool| {
        let selected = navigation.focused() == target;
        let color = match (selected, enabled) {
            (_, false) => INACTIVE,
            (true, _) => FOCUS_TEXT,
            (false, _) => MUTED,
        };
        let content = plated(text(label).size(20).color(color).into(), selected);
        container(if enabled {
            control_within(Message::Clicked(target), selected, content, 52, 190)
        } else {
            inert_row(content, 52, selected)
        })
        .width(200)
    };
    let mut choices = row![choice(Action::Back, Action::Back.label(), true)].spacing(18);
    for target in navigation.actions() {
        let enabled = device.power.allows(action) && !device.busy;
        choices = choices.push(choice(target, power_label(action), enabled));
    }
    let content = column![
        power_art(action, 130),
        Space::new().height(26),
        text(format!("{}?", power_label(action)))
            .size(28)
            .color(FOCUS_TEXT),
        text(detail).size(18).color(MUTED),
        Space::new().height(18),
        choices,
    ]
    .extend(device_status(device).map(menu_note))
    .spacing(8)
    .align_x(iced::Alignment::Center);
    // The distinct widget also drops a press inherited from the power list.
    mouse_area(container(content).center(Fill)).into()
}

fn device_status(device: DeviceView<'_>) -> Option<&str> {
    if device.busy {
        Some("Working…")
    } else {
        device.error
    }
}

#[derive(Clone, Copy)]
struct MenuMetrics {
    row_height: u32,
    row_gap: u32,
    title_size: u32,
    title_height: u32,
    section_gap: u32,
    back_height: u32,
    nav_gap: u32,
    split: bool,
}

impl MenuMetrics {
    fn split(self) -> Self {
        Self {
            row_height: 52,
            row_gap: 2,
            section_gap: 14,
            back_height: 48,
            nav_gap: 4,
            split: true,
            ..self
        }
    }

    fn grouped(self) -> Self {
        Self {
            row_height: match self.row_height {
                36 => 29,
                40 => 33,
                48 => 43,
                height => height,
            },
            ..self
        }
    }

    fn group_height(self) -> u32 {
        match (self.split, self.row_height) {
            (true, _) => 32,
            (false, ..36) => 16,
            _ => 18,
        }
    }

    fn label_size(self) -> u32 {
        match self.row_height {
            ..36 => 17,
            _ => 20,
        }
    }

    fn glyph_size(self) -> u32 {
        if self.row_height <= 40 { 20 } else { 24 }
    }

    fn heading_height(self, show_title: bool) -> u32 {
        if self.split {
            // Its page note, which is a section of its own.
            return BREADCRUMB_HEIGHT + self.section_gap;
        }
        BREADCRUMB_HEIGHT + u32::from(show_title) * (MENU_HEADING_GAP + self.title_height)
    }

    fn grouped_rows_height(self, rows: u32, groups: u32) -> u32 {
        rows * self.row_height + groups * self.group_height() + (rows + groups - 1) * self.row_gap
    }

    fn power_confirmation_height(self, show_title: bool) -> u32 {
        self.back_height
            + self.nav_gap
            + self.heading_height(show_title)
            + 2 * self.section_gap
            + self.grouped_rows_height(POWER_OPTIONS.len() as u32, 1)
            + self.grouped_rows_height(1, 1)
    }

    fn audio_height(self, show_title: bool, status: bool) -> u32 {
        self.back_height
            + self.nav_gap
            + self.heading_height(show_title)
            + self.section_gap
            + self.grouped_rows_height(3, 2)
            + u32::from(status) * (self.section_gap + APP_ERROR_HEIGHT)
    }
}

fn menu_metrics(available_height: f32) -> MenuMetrics {
    let (row_height, row_gap, title_size, title_height, section_gap, back_height, nav_gap) =
        if available_height < 310.0 {
            (36, 3, 28, 36, 6, 36, 8)
        } else if available_height < 390.0 {
            (40, 4, 34, 43, 8, 40, 14)
        } else if available_height < 560.0 {
            (48, 4, 28, 36, 12, 44, 21)
        } else {
            (54, 4, 28, 36, 18, 46, 29)
        };
    MenuMetrics {
        row_height,
        row_gap,
        title_size,
        title_height,
        section_gap,
        back_height,
        nav_gap,
        split: false,
    }
}

fn menu_row(
    icon: Element<'static, Message>,
    label: Element<'static, Message>,
    tail: Option<Element<'static, Message>>,
    focused: bool,
) -> Element<'static, Message> {
    let named = row![icon, label]
        .spacing(14)
        .align_y(iced::Alignment::Center);
    let mut item = row![plated(named.into(), focused)];
    if let Some(tail) = tail {
        item = item.push(Space::new().width(Fill)).push(tail);
    }
    item.align_y(iced::Alignment::Center).width(Fill).into()
}

fn menu_control<'a>(
    message: Message,
    focused: bool,
    content: Element<'a, Message>,
    height: u32,
) -> Element<'a, Message> {
    control_within(message, focused, content, height, FIELD_REACH)
}

fn control_within<'a>(
    message: Message,
    focused: bool,
    content: Element<'a, Message>,
    height: u32,
    reach: u32,
) -> Element<'a, Message> {
    let control = button(container(content).center_y(Fill))
        .width(Fill)
        .height(Fill)
        .padding([0, 12])
        .on_press(message)
        .style(move |_, status| control_style(focused, status));
    focus_row(control.into(), focused, height, reach)
}

fn inert_row(content: Element<'_, Message>, height: u32, focused: bool) -> Element<'_, Message> {
    let content = container(content)
        .width(Fill)
        .height(Fill)
        .padding([0, 12])
        .align_y(iced::Alignment::Center);
    focus_row(content.into(), focused, height, FIELD_REACH)
}

/// A focused row: a warm bar and lit dots fading out behind the words.
pub(crate) fn focus_row<'a, M: 'a>(
    content: Element<'a, M>,
    focused: bool,
    height: u32,
    reach: u32,
) -> Element<'a, M> {
    let bar = container(Space::new().width(3).height(Fill)).style(move |_| container::Style {
        background: focused.then(|| YOU.into()),
        border: Border::default().rounded(2),
        ..container::Style::default()
    });
    let content = row![bar, container(content).width(Fill)];
    lit(
        content.into(),
        focused.then(|| dots::field(reach, height)),
        height,
    )
}

/// `content` over dots. The tree keeps its shape, so a press survives a focus change.
pub(crate) fn lit<'a, M: 'a>(
    content: Element<'a, M>,
    under: Option<Picture>,
    height: u32,
) -> Element<'a, M> {
    let under = container(column![].extend(under.map(picture)))
        .width(Fill)
        .height(Fill)
        .clip(true);
    container(stack![under, content].width(Fill).height(Fill))
        .height(height)
        .into()
}

pub(crate) fn shorten(words: &str, limit: usize) -> String {
    match words.char_indices().nth(limit) {
        Some((end, _)) => format!("{}…", words[..end].trim_end()),
        None => words.to_owned(),
    }
}

/// Keeps words readable over the dots.
fn plated(content: Element<'_, Message>, focused: bool) -> Element<'_, Message> {
    plated_by(content, focused, 8)
}

pub(crate) fn plated_by<'a, M: 'a>(
    content: Element<'a, M>,
    focused: bool,
    inset: u16,
) -> Element<'a, M> {
    container(content)
        .padding([2, inset])
        .style(move |_| container::Style {
            background: focused.then(|| BACKGROUND.into()),
            border: Border::default().rounded(5),
            ..container::Style::default()
        })
        .into()
}

pub(crate) fn picture<'a, M: 'a>(picture: Picture) -> Element<'a, M> {
    image(picture.handle)
        .width(picture.width)
        .height(picture.height)
        .filter_method(image::FilterMethod::Nearest)
        .into()
}

/// A line of dots with a glint running along it while something is under way.
pub(crate) fn activity<'a, M: 'a>() -> Element<'a, M> {
    const DOTS: u8 = 12;
    let dots = (0..DOTS).map(|step| {
        let color = SYSTEM.scale_alpha(dots::shine(f32::from(step) / f32::from(DOTS - 1)));
        container(Space::new())
            .width(4)
            .height(4)
            .style(move |_| {
                container::Style::default()
                    .background(color)
                    .border(Border::default().rounded(2))
            })
            .into()
    });
    row(dots).spacing(3).into()
}

pub(crate) fn mark<M: 'static>(color: Color) -> Element<'static, M> {
    container(Space::new())
        .width(7)
        .height(7)
        .style(move |_| {
            container::Style::default()
                .background(color)
                .border(Border::default().rounded(3.5))
        })
        .into()
}

pub(crate) fn plate_style(radius: f32) -> container::Style {
    container::Style::default()
        .background(PLATE)
        .color(FOCUS_TEXT)
        .border(
            Border::default()
                .rounded(radius)
                .color(Color::from_rgba(1.0, 1.0, 1.0, 0.13))
                .width(1),
        )
}

pub(crate) fn control_text(focused: bool) -> Color {
    if focused { FOCUS_TEXT } else { TEXT }
}

pub(crate) fn control_style(focused: bool, status: button::Status) -> button::Style {
    let hovered = matches!(status, button::Status::Hovered | button::Status::Pressed);
    button::Style {
        background: (hovered && !focused).then(|| HOVER_SURFACE.into()),
        text_color: control_text(focused),
        border: Border::default().rounded(10),
        ..button::Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_pages_fit_the_tv() {
        let available = 720.0 - 2.0 * vertical_inset(720.0);
        assert!(available >= SPLIT.height);
        let metrics = menu_metrics(available).split().grouped();
        assert!(metrics.audio_height(true, true) as f32 <= available);
        let rail = 32 + 30 + 12 + metrics.back_height + 5 * metrics.row_height;
        assert!((rail + 8 * metrics.row_gap) as f32 <= available);
        assert!(list_capacity(available, false, false) >= 6);
    }

    #[test]
    fn compact_settings_leaves_room_for_back() {
        let actions = Page::Settings.actions();
        assert_eq!(actions.len(), 5);
        assert!(!actions.contains(&Action::Back));
        let rows = actions.len() as u32;
        for height in [288.0, 300.0, 320.0, 350.0, 420.0, 601.0] {
            let available = height - 2.0 * vertical_inset(height);
            let metrics = menu_metrics(available).grouped();
            let used = metrics.back_height
                + metrics.nav_gap
                + BREADCRUMB_HEIGHT
                + metrics.section_gap
                + metrics.grouped_rows_height(rows, 2);
            assert!(used as f32 <= available, "{used} > {available}");
        }
    }

    #[test]
    fn grouped_audio_fits_compact_height_with_status() {
        let height = 288.0;
        let available = height - 2.0 * vertical_inset(height);
        let metrics = menu_metrics(available).grouped();
        let used = metrics.audio_height(false, true);
        assert!(used as f32 <= available);
    }

    fn settings_row(id: &str, group: &'static str, enabled: bool) -> SettingsRow {
        SettingsRow::new(id, group, id, "", enabled)
    }

    fn picker_parent(choices: &[(&str, bool)]) -> SettingsRow {
        settings_row("resolution", "Mode", true).with_choices(
            choices
                .iter()
                .map(|&(id, current)| crate::settings::Choice::new(id, id, current))
                .collect(),
        )
    }

    #[test]
    fn display_picker_opens_at_current_and_closes_on_current_back_or_escape() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Display));
        nav.set_settings_rows(
            &[picker_parent(&[
                ("mode:small", false),
                ("mode:large", true),
            ])],
            false,
            false,
        );
        nav.input(Input::Right, &apps);
        for dismissal in [Input::Activate, Input::Back, Input::Left] {
            nav.input(Input::Activate, &apps);
            assert_eq!(nav.take_settings_request(), None);
            assert_eq!(
                nav.picker.as_ref().unwrap().focus.as_deref(),
                Some("mode:large"),
            );
            nav.input(dismissal, &apps);
            if matches!(dismissal, Input::Left) {
                nav.input(Input::Activate, &apps);
            }
            assert_eq!(nav.take_settings_request(), None);
            assert!(nav.picker.is_none());
            assert_eq!(nav.settings_page(), Some(SettingsPage::Display));
            assert_eq!(nav.settings_focus, Some(0));
            assert!(!nav.back_focused);
        }

        nav.input(Input::Activate, &apps);
        nav.input(Input::Up, &apps);
        nav.input(Input::Activate, &apps);
        assert!(nav.picker.is_none());
        assert_eq!(nav.take_settings_request().as_deref(), Some("mode:small"));
    }

    #[test]
    fn display_picker_refresh_preserves_identity_but_blocks_removed_or_old_intents() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Display));
        let initial = picker_parent(&[("small", true), ("large", false)]);
        nav.set_settings_rows(std::slice::from_ref(&initial), false, false);
        let parent_click = format!("{}:resolution", nav.settings_visit);
        nav.select_settings(&parent_click);
        nav.input(Input::Down, &apps);

        let visit = nav.settings_visit;
        let stale_choice = format!("{visit}:large");
        nav.set_settings_rows(
            &[
                settings_row("status", "Mode", false),
                picker_parent(&[("large", false), ("small", true)]),
            ],
            false,
            false,
        );
        assert_eq!(nav.settings_visit, visit);
        assert_eq!(nav.picker.as_ref().unwrap().focus.as_deref(), Some("large"));
        nav.select_settings(&parent_click);
        assert!(nav.picker.is_some());

        nav.set_settings_rows(
            &[picker_parent(&[("small", true), ("new", false)])],
            false,
            false,
        );
        nav.select_settings(&stale_choice);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.take_settings_request(), None);
        assert!(nav.picker.is_some());
        nav.activate(Action::Back);
        assert_eq!(nav.settings_focus, Some(0));
        nav.set_settings_rows(&[initial], false, false);
        nav.input(Input::Activate, &apps);
        nav.select_settings(&stale_choice);
        assert!(nav.picker.is_some());
        let visit = nav.settings_visit;
        nav.select_settings(&format!("{visit}:large"));
        assert_eq!(nav.take_settings_request().as_deref(), Some("large"));
        assert!(nav.picker.is_none());
    }

    #[test]
    fn display_picker_does_not_apply_a_choice_after_the_current_value_changes() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Display));
        nav.set_settings_rows(
            &[picker_parent(&[("small", true), ("large", false)])],
            false,
            false,
        );
        nav.input(Input::Right, &apps);
        nav.input(Input::Activate, &apps);
        let prior_current = format!("{}:small", nav.settings_visit);
        nav.set_settings_rows(
            &[picker_parent(&[("small", false), ("large", true)])],
            false,
            false,
        );
        nav.select_settings(&prior_current);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.take_settings_request(), None);
        assert!(nav.picker.is_some());
        nav.input(Input::Down, &apps);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.take_settings_request(), None);
        assert!(nav.picker.is_none());
    }

    #[test]
    fn display_picker_keeps_focus_visible_at_compact_heights() {
        for height in [288.0, 300.0, 320.0, 350.0, 420.0, 601.0] {
            let available = height - 2.0 * vertical_inset(height);
            let metrics = menu_metrics(available).grouped();
            let budget = picker_budget(available, metrics, true);
            for anchor in 0..40 {
                let window = picker_window(40, anchor, budget, metrics);
                assert!(window.contains(&anchor));
                let shown = window.len() as u32;
                assert!(
                    shown * metrics.row_height
                        + (shown - 1) * metrics.row_gap
                        + metrics.section_gap
                        + SETTINGS_PAGER_HEIGHT
                        <= budget
                );
            }
        }
    }

    #[test]
    fn network_scan_keeps_the_page_and_back_available_through_refresh() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.input(Input::Activate, &apps);
        nav.input(Input::Activate, &apps);
        let mut rows = vec![
            settings_row("toggle", "Connection", true),
            settings_row("scan", "Available networks", true),
        ];
        nav.set_settings_rows(&rows, false, false);
        for input in [Input::Right, Input::Down, Input::Activate] {
            nav.input(input, &apps);
        }
        assert_eq!(nav.take_settings_request().as_deref(), Some("scan"));
        assert_eq!(nav.settings_page(), Some(SettingsPage::Network));
        nav.set_settings_rows(&rows, true, false);
        rows.insert(0, settings_row("offline", "State", false));
        rows.push(settings_row("ssid", "Available networks", false));
        nav.set_settings_rows(&rows, false, false);
        assert_eq!(nav.settings_focus, Some(2));
        nav.input(Input::Left, &apps);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.focused(), Action::Open(Category::Network));
    }

    #[test]
    fn settings_focus_follows_the_id_across_reorder_and_back_rail() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Network));
        assert_eq!(nav.settings_page(), Some(SettingsPage::Network));
        nav.set_settings_rows(
            &[
                settings_row("state", "Connection", false),
                settings_row("toggle", "Connection", true),
                settings_row("active", "Available networks", false),
                settings_row("scan", "Available networks", true),
            ],
            false,
            false,
        );
        assert!(nav.back_focused);
        nav.input(Input::Right, &apps);
        assert_eq!(nav.settings_focus, Some(1));
        nav.input(Input::Down, &apps);
        assert_eq!(nav.settings_focus, Some(3));
        nav.input(Input::Left, &apps);
        nav.set_settings_rows(
            &[
                settings_row("scan", "Available networks", true),
                settings_row("state", "Connection", false),
                settings_row("toggle", "Connection", true),
            ],
            false,
            false,
        );
        nav.input(Input::Up, &apps);
        assert!(nav.back_focused);
        nav.input(Input::Right, &apps);
        assert_eq!(nav.settings_focus, Some(0));
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.take_settings_request().as_deref(), Some("scan"));
    }

    #[test]
    fn settings_pointer_revalidates_enabled_id_on_the_current_visit() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Network));
        let selection = format!("{}:scan", nav.settings_visit);
        nav.set_settings_rows(&[settings_row("scan", "Connection", true)], true, false);
        nav.select_settings(&selection);
        nav.input(Input::Right, &apps);
        assert!(nav.back_focused);
        assert_eq!(nav.take_settings_request(), None);
        nav.set_settings_rows(&[settings_row("scan", "Connection", false)], false, false);
        nav.select_settings(&selection);
        assert_eq!(nav.take_settings_request(), None);

        nav.activate(Action::Back);
        nav.activate(Action::Open(Category::Bluetooth));
        nav.set_settings_rows(
            &[settings_row("scan", "Nearby devices", true)],
            false,
            false,
        );
        nav.select_settings(&selection);
        assert!(nav.back_focused);
        assert_eq!(nav.take_settings_request(), None);
        nav.select_settings(&format!("{}:scan", nav.settings_visit));
        assert_eq!(nav.take_settings_request().as_deref(), Some("scan"));
    }

    #[test]
    fn display_preview_defaults_to_back_and_escape_reverts_in_place() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Display));
        nav.set_settings_rows(&[settings_row("scale", "Interface", true)], false, false);
        nav.input(Input::Right, &apps);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.take_settings_request().as_deref(), Some("scale"));
        let stale = format!("{}:keep", nav.settings_visit);
        let rows = [
            settings_row("keep", "Confirmation", true),
            settings_row("revert", "Confirmation", true),
        ];
        nav.set_settings_rows(&rows, false, true);
        nav.select_settings(&stale);
        nav.input(Input::Down, &apps);
        assert_eq!(nav.settings_anchor, 0);
        assert!(nav.back_focused);
        assert_eq!(nav.take_settings_request(), None);
        for input in [Input::Back, Input::Activate] {
            nav.input(input, &apps);
            assert_eq!(nav.take_settings_request().as_deref(), Some("revert"));
            assert_eq!(nav.settings_page(), Some(SettingsPage::Display));
            assert!(nav.back_focused);
        }
        nav.input(Input::Right, &apps);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.take_settings_request().as_deref(), Some("keep"));
        nav.set_settings_rows(&[], false, false);
        nav.input(Input::Back, &apps);
        assert_eq!(nav.settings_page(), None);
        assert_eq!(nav.focused(), Action::Open(Category::Display));
    }

    #[test]
    fn settings_window_keeps_focused_row_and_groups_in_the_height_budget() {
        let rows: Vec<_> = (0..40)
            .map(|index| {
                settings_row(
                    &index.to_string(),
                    if index < 20 {
                        "Connection"
                    } else {
                        "Available networks"
                    },
                    true,
                )
            })
            .collect();
        let metrics = menu_metrics(288.0).grouped();
        let budget = 185;
        for anchor in 0..rows.len() {
            let window = settings_window(&rows, anchor, metrics, budget);
            let groups = 1 + u32::from(window.contains(&19) && window.contains(&20));
            assert!(window.contains(&anchor));
            assert!(
                metrics.grouped_rows_height(window.len() as u32, groups)
                    + metrics.section_gap
                    + SETTINGS_PAGER_HEIGHT
                    <= budget
            );
        }
    }

    #[test]
    fn back_rail_arrows_browse_every_read_only_page_using_only_the_remote() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Bluetooth));
        let rows: Vec<_> = (0..24)
            .map(|index| settings_row(&index.to_string(), "Paired devices", false))
            .collect();
        let metrics = menu_metrics(288.0).grouped();
        let budget = 185;
        nav.set_settings_rows(&rows, false, false);

        let mut seen = vec![false; rows.len()];
        for _ in 0..=rows.len() {
            nav.input(Input::Right, &apps);
            assert!(nav.back_focused);
            assert_eq!(nav.settings_focus, None);
            seen[settings_window(&rows, nav.settings_anchor, metrics, budget)].fill(true);
            nav.input(Input::Down, &apps);
            nav.set_settings_rows(&rows, false, false);
        }
        assert!(seen.into_iter().all(|seen| seen));
        assert_eq!(nav.settings_anchor, rows.len() - 1);
        for _ in 0..=rows.len() {
            nav.input(Input::Up, &apps);
        }
        assert_eq!(nav.settings_anchor, 0);
        assert_eq!(nav.take_settings_request(), None);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.focused(), Action::Open(Category::Bluetooth));
    }

    #[test]
    fn browsing_statuses_restores_the_last_action_and_preserves_position_through_refresh() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Network));
        let mut rows = vec![settings_row("scan", "Connection", true)];
        rows.extend(
            (0..10).map(|index| settings_row(&index.to_string(), "Available networks", false)),
        );
        nav.set_settings_rows(&rows, false, false);
        nav.input(Input::Right, &apps);
        nav.input(Input::Left, &apps);
        for _ in 0..5 {
            nav.input(Input::Down, &apps);
        }
        assert_eq!(nav.settings_anchor, 5);
        rows.insert(1, settings_row("wired", "Connection", false));
        nav.set_settings_rows(&rows, false, false);
        assert_eq!(nav.settings_anchor, 6);
        assert_eq!(nav.take_settings_request(), None);
        nav.input(Input::Right, &apps);
        assert_eq!(nav.settings_anchor, 0);
        assert!(!nav.back_focused);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.take_settings_request().as_deref(), Some("scan"));
    }

    #[test]
    fn tray_does_not_take_space_without_icons_or_available_width() {
        let icons = [Icon {
            title: String::new(),
            graphic: Graphic::Fallback,
            target: Default::default(),
        }];
        assert!(status_tray(&[], 2, 26).is_none());
        assert!(status_tray(&icons, 0, 26).is_none());
        assert!(status_tray(&icons, 1, 26).is_some());
        assert_eq!(tray_capacity(292.0, 48, 21, 26), 2);
        assert_eq!(tray_capacity(249.0, 48, 21, 26), 0);
    }

    #[test]
    fn home_moves_horizontally_and_clamps_at_the_ends() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.input(Input::Left, &apps);
        assert_eq!(nav.focused(), Action::Settings);
        nav.input(Input::Right, &apps);
        nav.input(Input::Right, &apps);
        assert_eq!(nav.focused(), Action::Power);
        nav.input(Input::Down, &apps);
        assert_eq!(nav.hold_target(), None);
        nav.input(Input::Back, &apps);
        assert_eq!(nav.focused(), Action::Power);
        nav.input(Input::Left, &apps);
        assert_eq!(nav.focused(), Action::Settings);
    }

    #[test]
    fn settings_routes_each_category_and_restores_its_focus() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.page, Page::Settings);
        nav.input(Input::Up, &apps);

        for category in [
            Category::Network,
            Category::Bluetooth,
            Category::Display,
            Category::Audio,
            Category::Update,
        ] {
            assert_eq!(nav.focused(), Action::Open(category));
            nav.input(Input::Activate, &apps);
            assert_eq!(nav.page, Page::Detail(category));
            assert_eq!(nav.focused(), Action::Back);
            if category != Category::Audio {
                for input in [Input::Right, Input::Up, Input::Down] {
                    nav.input(input, &apps);
                    assert_eq!(nav.focused(), Action::Back);
                }
            }
            nav.input(Input::Back, &apps);
            assert_eq!(nav.page, Page::Settings);
            assert_eq!(nav.focused(), Action::Open(category));
            nav.input(Input::Down, &apps);
        }

        nav.input(Input::Down, &apps);
        assert_eq!(nav.focused(), Action::Open(Category::Update));
        nav.input(Input::Left, &apps);
        assert_eq!(nav.focused(), Action::Back);
        nav.input(Input::Up, &apps);
        nav.input(Input::Down, &apps);
        assert_eq!(nav.focused(), Action::Back);
        nav.input(Input::Right, &apps);
        assert_eq!(nav.focused(), Action::Open(Category::Update));
        nav.input(Input::Left, &apps);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.page, Page::Home);
        assert_eq!(nav.focused(), Action::Settings);
    }

    #[test]
    fn audio_output_can_open_without_volume_and_back_restores_its_row() {
        let mut nav = Navigation::default();
        let apps = Apps::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Audio));
        nav.input(Input::Right, &apps);
        assert_eq!(nav.focused(), Action::AudioOutput);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.settings_page(), Some(SettingsPage::AudioOutput));
        nav.input(Input::Back, &apps);
        assert!(nav.in_audio());
        assert_eq!(nav.focused(), Action::AudioOutput);
    }

    #[test]
    fn pointer_can_open_pages_and_only_activates_current_page_actions() {
        let apps = Apps::default();
        let mut nav = Navigation::default();
        nav.activate(Action::Settings);
        nav.activate(Action::Open(Category::Audio));
        assert_eq!(nav.page, Page::Detail(Category::Audio));
        nav.activate(Action::Power);
        assert_eq!(nav.page, Page::Detail(Category::Audio));
        nav.activate(Action::Back);
        assert_eq!(nav.focused(), Action::Open(Category::Audio));
        nav.activate(Action::Back);
        assert_eq!(nav.focused(), Action::Settings);

        nav.activate(Action::Power);
        assert_eq!(nav.page, Page::Power);
        nav.input(Input::Right, &apps);
        nav.input(Input::Down, &apps);
        assert_eq!(nav.focused(), Action::Back);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.page, Page::Home);
        assert_eq!(nav.focused(), Action::Power);
    }

    #[test]
    fn power_requires_a_second_activation_and_back_restores_the_selected_row() {
        let apps = Apps::default();
        let mut nav = Navigation {
            power_available: [true, false, true],
            ..Navigation::default()
        };
        nav.activate(Action::Power);
        assert!(nav.in_power());
        assert_eq!(nav.focused(), Action::Back);
        nav.input(Input::Right, &apps);
        assert_eq!(nav.focused(), Action::PowerOption(PowerAction::Sleep));
        nav.input(Input::Down, &apps);
        let shutdown = Action::PowerOption(PowerAction::ShutDown);
        assert_eq!(nav.focused(), shutdown);
        assert_eq!(nav.input(Input::Activate, &apps), None);
        assert_eq!(nav.take_device_request(), None);
        assert!(nav.in_power());
        assert_eq!(nav.page, Page::ConfirmPower(PowerAction::ShutDown));
        assert_eq!(nav.focused(), Action::Back);
        assert_eq!(nav.input(Input::Activate, &apps), None);
        assert_eq!(nav.take_device_request(), None);
        assert_eq!(nav.page, Page::Power);
        assert_eq!(nav.focused(), shutdown);

        nav.input(Input::Activate, &apps);
        nav.input(Input::Back, &apps);
        assert_eq!(nav.focused(), shutdown);
        nav.input(Input::Activate, &apps);
        nav.input(Input::Right, &apps);
        nav.input(Input::Left, &apps);
        assert_eq!(nav.focused(), Action::Back);
        nav.input(Input::Right, &apps);
        assert_eq!(nav.input(Input::Activate, &apps), None);
        assert_eq!(
            nav.take_device_request(),
            Some(DeviceRequest::Power(PowerAction::ShutDown))
        );
        assert_eq!(nav.take_device_request(), None);
        assert_eq!(nav.focused(), shutdown);
    }

    #[test]
    fn power_pointer_messages_are_scoped_to_confirmation_visit_and_capability() {
        let mut nav = Navigation {
            power_available: [true, true, false],
            ..Navigation::default()
        };
        nav.activate(Action::Power);
        let sleep = Action::PowerOption(PowerAction::Sleep);
        nav.activate(sleep);
        let old_confirm = nav.actions().next().unwrap();
        nav.activate(sleep);
        nav.activate(Action::PowerOption(PowerAction::Restart));
        assert_eq!(nav.page, Page::ConfirmPower(PowerAction::Sleep));
        assert_eq!(nav.take_device_request(), None);
        nav.activate(Action::Back);
        assert_eq!(nav.focused(), sleep);
        nav.activate(old_confirm);
        nav.activate(sleep);
        let current_confirm = nav.actions().next().unwrap();
        assert_ne!(old_confirm, current_confirm);
        nav.activate(old_confirm);
        assert_eq!(nav.take_device_request(), None);

        nav.set_device_availability(false, &PowerState::default());
        nav.activate(current_confirm);
        assert_eq!(nav.take_device_request(), None);
        let apps = Apps::default();
        nav.input(Input::Right, &apps);
        assert_eq!(nav.focused(), Action::Back);
        nav.power_available[0] = true;
        nav.activate(current_confirm);
        nav.activate(current_confirm);
        assert_eq!(
            nav.take_device_request(),
            Some(DeviceRequest::Power(PowerAction::Sleep))
        );
        assert_eq!(nav.page, Page::Power);
    }

    #[test]
    fn home_clears_app_menu_and_invalidates_old_power_confirmation() {
        let apps = Apps {
            registered: vec![crate::apps::Registered::fixture("fixture")],
            ..Apps::default()
        };
        let mut nav = Navigation {
            power_available: [true, false, false],
            ..Navigation::default()
        };
        nav.input(Input::Down, &apps);
        nav.hold_select(&apps);
        assert!(nav.app_menu.is_some());
        nav.go_home();
        assert_eq!(nav.focused(), Action::Settings);
        assert!(nav.app_menu.is_none());
        assert!(nav.app_focus.is_none());

        let sleep = Action::PowerOption(PowerAction::Sleep);
        nav.activate(Action::Power);
        nav.activate(sleep);
        let old_confirm = nav.actions().next().unwrap();
        nav.go_home();
        nav.activate(old_confirm);
        assert_eq!(nav.take_device_request(), None);
        assert_eq!(nav.focused(), Action::Settings);

        nav.activate(Action::Power);
        nav.activate(sleep);
        assert_eq!(nav.page, Page::ConfirmPower(PowerAction::Sleep));
        nav.activate(old_confirm);
        assert_eq!(nav.take_device_request(), None);
    }

    #[test]
    fn compact_power_confirmation_keeps_a_separate_pointer_target() {
        for height in [288.0, 300.0, 320.0, 350.0, 420.0, 601.0, 1080.0] {
            let available = height - 2.0 * vertical_inset(height);
            let metrics = menu_metrics(available).grouped();
            let show_title = metrics.power_confirmation_height(true) as f32 <= available;
            assert!(metrics.power_confirmation_height(show_title) as f32 <= available);
            assert!(metrics.section_gap > 2);
        }
    }

    #[test]
    fn audio_controls_follow_availability_and_restore_the_settings_row() {
        let apps = Apps::default();
        let power = PowerState::default();
        let mut nav = Navigation::default();
        let settings_row = Action::Open(Category::Audio);
        nav.activate(Action::Settings);
        nav.activate(settings_row);
        assert!(nav.in_audio());
        nav.activate(Action::Audio(AudioAction::ToggleMute));
        assert_eq!(nav.take_device_request(), None);

        nav.set_device_availability(true, &power);
        nav.input(Input::Right, &apps);
        assert_eq!(nav.focused(), Action::Volume);
        nav.input(Input::Activate, &apps);
        assert_eq!(nav.take_device_request(), None);
        for (input, action) in [
            (Input::Left, AudioAction::Down),
            (Input::Right, AudioAction::Up),
        ] {
            nav.input(input, &apps);
            assert_eq!(
                nav.take_device_request(),
                Some(DeviceRequest::Audio(action))
            );
            assert_eq!(nav.focused(), Action::Volume);
        }
        nav.input(Input::Down, &apps);
        assert_eq!(nav.focused(), Action::Audio(AudioAction::ToggleMute));
        nav.input(Input::Activate, &apps);
        assert_eq!(
            nav.take_device_request(),
            Some(DeviceRequest::Audio(AudioAction::ToggleMute))
        );
        nav.input(Input::Left, &apps);
        assert_eq!(nav.focused(), Action::Back);
        nav.input(Input::Right, &apps);
        nav.input(Input::Up, &apps);
        assert_eq!(nav.focused(), Action::Volume);
        nav.activate(Action::Audio(AudioAction::Up));
        assert_eq!(
            nav.take_device_request(),
            Some(DeviceRequest::Audio(AudioAction::Up))
        );
        nav.set_device_availability(false, &power);
        assert_eq!(nav.focused(), Action::Back);
        nav.activate(Action::Audio(AudioAction::Down));
        assert_eq!(nav.take_device_request(), None);
        nav.input(Input::Back, &apps);
        assert!(!nav.in_audio());
        assert_eq!(nav.focused(), settings_row);
        nav.activate(Action::Audio(AudioAction::ToggleMute));
        assert_eq!(nav.take_device_request(), None);
    }

    fn registered_apps(ids: &[&str]) -> Apps {
        Apps {
            registered: ids.iter().map(|id| Registered::fixture(id)).collect(),
            ..Apps::default()
        }
    }

    fn request(id: &str, command: AppCommand) -> Option<AppRequest> {
        Some(AppRequest {
            id: id.to_owned(),
            command,
        })
    }

    #[test]
    fn remote_tap_and_navigation_select_only_the_focused_card() {
        let apps = registered_apps(&["one", "two"]);
        let mut nav = Navigation::default();
        assert_eq!(nav.hold_target(), None);
        assert_eq!(nav.input(Input::Down, &apps), None);
        assert_eq!(nav.hold_target(), Some("one"));
        nav.input(Input::Left, &apps);
        assert_eq!(
            nav.input(Input::Activate, &apps),
            request("one", AppCommand::Open)
        );
        nav.input(Input::Down, &apps);
        nav.input(Input::Down, &apps);
        assert_eq!(
            nav.input(Input::Activate, &apps),
            request("two", AppCommand::Open)
        );
        assert_eq!(nav.hold_target(), Some("two"));
        nav.input(Input::Up, &apps);
        assert_eq!(nav.hold_target(), Some("one"));
        nav.input(Input::Up, &apps);
        assert_eq!(nav.hold_target(), None);
        nav.input(Input::Down, &apps);
        assert_eq!(nav.hold_target(), Some("one"));
        nav.input(Input::Back, &apps);
        assert_eq!(nav.hold_target(), None);
        assert_eq!(nav.page, Page::Home);
    }

    #[test]
    fn reconcile_keeps_id_on_reorder_then_clamps_on_removal() {
        let mut nav = Navigation::default();
        let apps = registered_apps(&["one", "two", "three"]);
        assert_eq!(
            nav.select_app("two".into(), &apps),
            request("two", AppCommand::Open)
        );

        let apps = registered_apps(&["one", "three", "two"]);
        nav.reconcile(&apps);
        assert_eq!(nav.app_index(), 2);
        assert_eq!(nav.hold_target(), Some("two"));
        nav.hold_select(&apps);

        let apps = registered_apps(&["one", "three"]);
        nav.reconcile(&apps);
        assert_eq!(nav.app_menu, None);
        assert_eq!(nav.hold_target(), Some("three"));
        assert_eq!(nav.select_app("two".into(), &apps), None);

        nav.reconcile(&Apps::default());
        assert_eq!(nav.hold_target(), None);
    }

    #[test]
    fn pointer_can_page_without_selecting_and_cannot_select_from_menus() {
        let apps = registered_apps(&["one", "two", "three"]);
        let mut nav = Navigation::default();
        assert_eq!(nav.input(Input::AppPage(2), &apps), None);
        assert_eq!(nav.hold_target(), Some("three"));
        assert_eq!(
            nav.select_app("three".into(), &apps),
            request("three", AppCommand::Open)
        );

        nav.activate(Action::Settings);
        assert_eq!(nav.input(Input::AppPage(0), &apps), None);
        assert_eq!(nav.select_app("one".into(), &apps), None);
        nav.show_app_menu("one".into(), &apps);
        assert_eq!(nav.app_menu, None);
        assert_eq!(nav.hold_target(), None);
    }

    #[test]
    fn wheel_and_page_keys_stop_at_the_ends() {
        let apps = registered_apps(&["one", "two", "three"]);
        let mut nav = Navigation::default();
        nav.input(Input::Scroll(1), &apps);
        assert_eq!(nav.hold_target(), Some("two"));
        nav.input(Input::Scroll(i32::MAX), &apps);
        assert_eq!(nav.hold_target(), Some("three"));
        nav.input(Input::Scroll(i32::MIN), &apps);
        assert_eq!(nav.hold_target(), Some("one"));
        nav.input(Input::Menu, &apps);
        assert_eq!(nav.app_menu, Some(AppCommand::Open));
    }

    #[test]
    fn tab_goes_round_home_and_between_back_and_the_page() {
        let apps = registered_apps(&["one"]);
        let mut nav = Navigation::default();
        nav.input(Input::NextGroup, &apps);
        assert_eq!(nav.focused(), Action::Power);
        nav.input(Input::NextGroup, &apps);
        assert_eq!(nav.hold_target(), Some("one"));
        nav.input(Input::NextGroup, &apps);
        assert_eq!((nav.apps_focused, nav.focused()), (false, Action::Settings));
        nav.input(Input::PreviousGroup, &apps);
        assert_eq!(nav.hold_target(), Some("one"));
        nav.activate(Action::Settings);
        let back = nav.back_focused;
        nav.input(Input::NextGroup, &apps);
        assert_ne!(nav.back_focused, back);
        nav.input(Input::NextGroup, &apps);
        assert_eq!(nav.back_focused, back);
    }

    #[test]
    fn hold_defaults_to_open_and_escape_restores_the_same_card() {
        let mut apps = registered_apps(&["one", "two"]);
        apps.running = vec!["two".into()];
        let mut nav = Navigation::default();
        nav.input(Input::AppPage(1), &apps);
        nav.hold_select(&apps);
        assert_eq!(nav.hold_target(), None);
        assert_eq!(nav.app_menu, Some(AppCommand::Open));
        assert_eq!(app_commands(&apps, "two").len(), 3);
        assert_eq!(nav.input(Input::Back, &apps), None);
        assert_eq!(nav.hold_target(), Some("two"));
        nav.hold_select(&apps);
        assert_eq!(
            nav.input(Input::Activate, &apps),
            request("two", AppCommand::Open)
        );
        assert_eq!(nav.hold_target(), Some("two"));
    }

    #[test]
    fn app_menu_moves_left_to_back_and_right_to_last_command() {
        let mut apps = registered_apps(&["one", "two"]);
        apps.running = vec!["two".into()];
        let mut nav = Navigation::default();
        nav.input(Input::AppPage(1), &apps);
        nav.hold_select(&apps);
        nav.input(Input::Down, &apps);
        assert_eq!(nav.app_menu, Some(AppCommand::Close));
        nav.input(Input::Left, &apps);
        assert!(nav.back_focused);
        nav.input(Input::Up, &apps);
        nav.input(Input::Down, &apps);
        assert!(nav.back_focused);
        nav.input(Input::Right, &apps);
        assert!(!nav.back_focused);
        assert_eq!(nav.app_menu, Some(AppCommand::Close));
        nav.input(Input::Down, &apps);
        assert_eq!(nav.app_menu, Some(AppCommand::Relaunch));
        nav.input(Input::Left, &apps);
        assert_eq!(nav.input(Input::Activate, &apps), None);
        assert_eq!(nav.app_menu, None);
        assert!(!nav.back_focused);
        assert_eq!(nav.hold_target(), Some("two"));
    }

    #[test]
    fn pointer_back_message_dismisses_held_app_menu_and_restores_card() {
        let mut tivi = crate::Tivi::new();
        tivi.apps = registered_apps(&["one", "two"]);
        tivi.navigation.input(Input::AppPage(1), &tivi.apps);
        tivi.navigation.hold_select(&tivi.apps);
        assert_eq!(tivi.navigation.app_menu, Some(AppCommand::Open));
        assert!(!tivi.navigation.back_focused);
        let _ = tivi.update(Message::Clicked(Action::Back));
        assert_eq!(tivi.navigation.app_menu, None);
        assert_eq!(tivi.navigation.hold_target(), Some("two"));
    }

    #[test]
    fn app_removal_keeps_settings_back_focused() {
        let apps = registered_apps(&["one"]);
        let mut nav = Navigation::default();
        nav.input(Input::Down, &apps);
        nav.activate(Action::Settings);
        nav.input(Input::Left, &apps);

        let empty = Apps::default();
        nav.reconcile(&empty);
        assert!(nav.back_focused);
        nav.input(Input::Activate, &empty);
        assert_eq!(nav.page, Page::Home);
    }

    #[test]
    fn remote_close_and_pointer_relaunch_require_known_running_state() {
        let mut apps = registered_apps(&["one", "two"]);
        apps.running = vec!["two".into()];
        let mut nav = Navigation::default();
        nav.show_app_menu("two".into(), &apps);
        assert_eq!(nav.select_app("one".into(), &apps), None);
        nav.input(Input::Down, &apps);
        assert_eq!(
            nav.input(Input::Activate, &apps),
            request("two", AppCommand::Close)
        );
        nav.show_app_menu("two".into(), &apps);
        assert_eq!(
            nav.input(Input::AppMenuCommand(AppCommand::Relaunch), &apps),
            request("two", AppCommand::Relaunch)
        );
        nav.show_app_menu("one".into(), &apps);
        nav.input(Input::Down, &apps);
        assert_eq!(nav.app_menu, Some(AppCommand::Open));
        assert_eq!(
            nav.input(Input::AppMenuCommand(AppCommand::Close), &apps),
            None
        );
    }

    #[test]
    fn running_status_loss_immediately_focuses_open_and_blocks_stale_pointer_actions() {
        for (focused, down_presses) in [(AppCommand::Close, 1), (AppCommand::Relaunch, 2)] {
            let mut apps = registered_apps(&["one"]);
            apps.running = vec!["one".into()];
            let mut nav = Navigation::default();
            nav.show_app_menu("one".into(), &apps);
            for _ in 0..down_presses {
                nav.input(Input::Down, &apps);
            }
            assert_eq!(nav.app_menu, Some(focused));

            if focused == AppCommand::Close {
                apps.windows_error = Some("failed scan".into());
            } else {
                apps.running.clear();
            }
            nav.reconcile(&apps);
            assert_eq!(app_commands(&apps, "one"), &[AppCommand::Open]);
            assert_eq!(nav.app_menu, Some(AppCommand::Open));

            let mut pointer_nav = nav.clone();
            for stale in [AppCommand::Close, AppCommand::Relaunch] {
                assert_eq!(pointer_nav.input(Input::AppMenuCommand(stale), &apps), None);
                assert_eq!(pointer_nav.app_menu, Some(AppCommand::Open));
            }
            assert_eq!(
                nav.input(Input::Activate, &apps),
                request("one", AppCommand::Open)
            );
            assert_eq!(nav.hold_target(), Some("one"));
        }
    }

    #[test]
    fn a_home_of_only_apps_never_focuses_a_missing_control() {
        let mut apps = registered_apps(&["one", "two"]);
        let mut nav = Navigation::apps_only();
        nav.reconcile(&apps);
        assert_eq!(nav.hold_target(), Some("one"));
        for input in [
            Input::Up,
            Input::Left,
            Input::Back,
            Input::NextGroup,
            Input::PreviousGroup,
        ] {
            assert_eq!(nav.input(input, &apps), None);
            assert_eq!(nav.hold_target(), Some("one"));
        }
        let _ = nav.input(Input::Down, &apps);
        assert_eq!(
            nav.input(Input::Activate, &apps),
            request("two", AppCommand::Open)
        );
        apps.registered.clear();
        nav.reconcile(&apps);
        assert_eq!(nav.input(Input::Activate, &apps), None);
        assert!(nav.at_rest());
        assert!(list_capacity(700.0, false, true) > list_capacity(700.0, false, false));
    }

    #[test]
    fn app_list_keeps_focus_visible_at_every_height() {
        for compact in [false, true] {
            for height in [100.0, 288.0, 460.0, 670.0, 1080.0] {
                let capacity = list_capacity(height, compact, false);
                assert!(list_window(capacity, 0, 0).is_empty());
                for index in 0..24 {
                    let window = list_window(capacity, 24, index);
                    assert!(window.contains(&index));
                    assert!(window.end <= 24);
                }
            }
        }
    }

    #[test]
    fn compact_home_fits_two_apps_or_full_app_menu_and_an_error() {
        for height in [288.0, 300.0, 320.0] {
            let available = height - 2.0 * vertical_inset(height);
            let (row, focused, pager) = list_metrics(true);
            let rows = list_capacity(available, true, false) as u32;
            assert!(rows >= 2, "{rows} at {height}");
            let list = pager + PAGER_GAP + focused + (rows - 1) * row;
            for compact_header in [false, true] {
                let (header, _, _) = header_metrics(compact_header);
                let used = header + list + 2 * home_gap(true) + APP_ERROR_HEIGHT;
                assert!(used as f32 <= available);
            }
            let metrics = menu_metrics(available);
            let menu = metrics.back_height
                + metrics.nav_gap
                + metrics.title_height
                + 2 * metrics.section_gap
                + 3 * metrics.row_height
                + 2 * metrics.row_gap
                + APP_ERROR_HEIGHT;
            assert!(menu as f32 <= available);
        }
    }

    #[test]
    fn card_labels_bound_long_unicode_and_replace_control_characters() {
        assert_eq!(card_label("Normal title"), "Normal title");
        assert_eq!(card_label("A\nB"), "A B");
        let label = "名".repeat(101);
        assert_eq!(card_label(&label), format!("{}…", "名".repeat(100)));
    }
}
