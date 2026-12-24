use std::borrow::Cow;
use std::fmt;

use iced::widget::{column, container, mouse_area, responsive, row, text};
use iced::{Border, Color, Element, Fill};

use crate::{dots, ui};

const HOVER_SURFACE: Color = Color::from_rgb8(23, 24, 27);
const TEXT: Color = Color::from_rgb8(196, 199, 205);
const FOCUS_TEXT: Color = Color::from_rgb8(241, 243, 247);
const MUTED: Color = Color::from_rgb8(149, 153, 162);
const INACTIVE: Color = Color::from_rgb8(121, 125, 133);
const YOU: Color = Color::from_rgb8(250, 245, 235);
const FAILED: Color = Color::from_rgb8(255, 122, 105);

const LETTERS: [&[u8]; 4] = [b"qwertyuiop", b"asdfghjkl", b"zxcvbnm", b"1234567890"];
const SYMBOLS: [&[u8]; 4] = [b"!\"#$%&'(", b")*+,-./:", b";<=>?@[\\", b"]^_`{|}~"];
const ACTIONS: [Key; 2] = [Key::Back, Key::Connect];
const EDITING: [Key; 4] = [Key::Shift, Key::Symbols, Key::Space, Key::Erase];
const EDIT_ROW: usize = LETTERS.len() + 1;
const PASSWORD_LIMIT: usize = 64;

#[derive(Clone)]
pub(crate) enum Input {
    Up,
    Down,
    Left,
    Right,
    Select,
    Back,
    Erase,
    Type(String),
    Press {
        row: usize,
        column: usize,
        shifted: bool,
        symbols: bool,
    },
}

impl fmt::Debug for Input {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Left => "Left",
            Self::Right => "Right",
            Self::Select => "Select",
            Self::Back => "Back",
            Self::Erase => "Erase",
            Self::Type(_) => "Type([redacted])",
            Self::Press { .. } => "Press",
        })
    }
}

pub(crate) enum Outcome {
    None,
    Cancel,
    Submit(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Back,
    Connect,
    Character(char),
    Shift,
    Symbols,
    Space,
    Erase,
}

impl Key {
    fn label(self, form: &Form) -> Cow<'static, str> {
        match self {
            Self::Back => "Back".into(),
            Self::Connect => "Connect".into(),
            Self::Character(character) => character.to_string().into(),
            Self::Shift if form.shifted => "Shift on".into(),
            Self::Shift => "Shift".into(),
            Self::Symbols if form.symbols => "ABC".into(),
            Self::Symbols => "Symbols".into(),
            Self::Space => "Space".into(),
            Self::Erase => "Erase".into(),
        }
    }
}

pub(crate) struct Form {
    label: String,
    protected: bool,
    sae: bool,
    password: String,
    shifted: bool,
    symbols: bool,
    row: usize,
    column: usize,
}

impl Form {
    pub(crate) fn new(label: String, protected: bool) -> Self {
        Self {
            label: label.replace(char::is_control, "�"),
            protected,
            sae: false,
            password: String::new(),
            shifted: false,
            symbols: false,
            row: 0,
            column: 0,
        }
    }

    pub(crate) fn with_sae(mut self) -> Self {
        self.sae = true;
        self
    }

    pub(crate) fn update(&mut self, input: Input) -> Outcome {
        match input {
            Input::Up => self.move_to_row(self.row.saturating_sub(1)),
            Input::Down => self.move_to_row((self.row + 1).min(self.row_count() - 1)),
            Input::Left => self.column = self.column.saturating_sub(1),
            Input::Right => self.column = (self.column + 1).min(self.row_len(self.row) - 1),
            Input::Select => return self.activate(),
            Input::Back => return self.cancel(),
            Input::Erase => self.erase(),
            Input::Type(value) => {
                if self.protected
                    && value.len() <= PASSWORD_LIMIT - self.password.len()
                    && value.bytes().all(printable)
                {
                    self.password.push_str(&value);
                }
            }
            Input::Press {
                row,
                column,
                shifted,
                symbols,
            } => {
                if self.key(row, column).is_some()
                    && (row == 0
                        || row == EDIT_ROW
                        || (shifted == self.shifted && symbols == self.symbols))
                {
                    self.row = row;
                    self.column = column;
                    return self.activate();
                }
            }
        }
        Outcome::None
    }

    fn move_to_row(&mut self, row: usize) {
        self.column = (2 * self.column + 1) * self.row_len(row) / (2 * self.row_len(self.row));
        self.row = row;
    }

    fn row_count(&self) -> usize {
        if self.protected { EDIT_ROW + 1 } else { 1 }
    }

    fn character_row(&self, row: usize) -> Option<&'static [u8]> {
        if self.symbols { &SYMBOLS } else { &LETTERS }
            .get(row.checked_sub(1)?)
            .copied()
    }

    fn row_len(&self, row: usize) -> usize {
        match row {
            0 => ACTIONS.len(),
            EDIT_ROW => EDITING.len(),
            _ => self.character_row(row).map_or(0, <[u8]>::len),
        }
    }

    fn key(&self, row: usize, column: usize) -> Option<Key> {
        if row >= self.row_count() {
            return None;
        }
        match row {
            0 => ACTIONS.get(column).copied(),
            EDIT_ROW => EDITING.get(column).copied(),
            _ => {
                let &byte = self.character_row(row)?.get(column)?;
                let byte = if self.shifted && !self.symbols {
                    byte.to_ascii_uppercase()
                } else {
                    byte
                };
                Some(Key::Character(char::from(byte)))
            }
        }
    }

    fn activate(&mut self) -> Outcome {
        match self.key(self.row, self.column) {
            Some(Key::Back) => return self.cancel(),
            Some(Key::Connect) if self.can_connect() => {
                self.reset_focus();
                return Outcome::Submit(std::mem::take(&mut self.password));
            }
            Some(Key::Character(character)) => self.push(character),
            Some(Key::Space) => self.push(' '),
            Some(Key::Erase) => self.erase(),
            Some(Key::Shift) => {
                self.shifted = !self.shifted;
                self.symbols = false;
            }
            Some(Key::Symbols) => self.symbols = !self.symbols,
            _ => {}
        }
        Outcome::None
    }

    fn push(&mut self, character: char) {
        if self.password.len() < PASSWORD_LIMIT {
            self.password.push(character);
        }
    }

    fn erase(&mut self) {
        self.password.pop();
    }

    fn can_connect(&self) -> bool {
        if !self.protected {
            true
        } else if self.sae {
            !self.password.is_empty()
        } else {
            match self.password.len() {
                8..=63 => true,
                PASSWORD_LIMIT => self.password.bytes().all(|byte| byte.is_ascii_hexdigit()),
                _ => false,
            }
        }
    }

    fn cancel(&mut self) -> Outcome {
        self.reset_focus();
        drop(std::mem::take(&mut self.password));
        Outcome::Cancel
    }

    fn reset_focus(&mut self) {
        self.row = 0;
        self.column = 0;
        self.shifted = false;
        self.symbols = false;
    }

    fn mask(&self) -> String {
        let count = self.password.len();
        if count == 0 {
            return "Enter password".into();
        }
        format!(
            "{}{}  ({count})",
            "•".repeat(count.min(16)),
            if count > 16 { "…" } else { "" }
        )
    }

    pub(crate) fn view(&self, busy: bool, error: Option<&str>) -> Element<'_, Input> {
        let error = error.map(str::to_owned);
        responsive(move |size| self.content(busy, error.as_deref(), size)).into()
    }

    fn content(&self, busy: bool, error: Option<&str>, size: iced::Size) -> Element<'_, Input> {
        let compact = size.height < 390.0;
        let (height, gap, padding, title_size) = if compact {
            (23, 3, 10, 23)
        } else {
            (42, 6, 24, 32)
        };
        let width = (size.width as u32).saturating_sub(2 * padding).min(680);
        let mut content = column![
            caption("Connect to"),
            container(
                text(self.label.as_str())
                    .size(title_size)
                    .wrapping(text::Wrapping::None)
                    .color(FOCUS_TEXT)
            )
            .width(Fill)
            .clip(true),
        ]
        .spacing(gap)
        .width(Fill);

        if self.protected {
            content = content.push(
                container(
                    row![
                        caption("Password"),
                        text(self.mask())
                            .size(if compact { 14 } else { 20 })
                            .color(YOU),
                    ]
                    .spacing(10)
                    .align_y(iced::Alignment::Center),
                )
                .center_y(height)
                .width(Fill)
                .padding([0, 2]),
            );
        } else {
            content = content.push(caption("Open network, no password"));
        }
        if let Some(status) = if busy { Some("Connecting…") } else { error } {
            let status = text(status.to_owned())
                .size(15)
                .color(if busy { TEXT } else { FAILED });
            content = content.push(
                row![]
                    .extend(busy.then(ui::activity))
                    .push(status)
                    .spacing(10)
                    .align_y(iced::Alignment::Center),
            );
        }

        content = content.push(self.key_row(0, busy, height, gap, width));
        if self.protected {
            content = content.push(caption(if self.sae {
                "1 to 64 characters"
            } else {
                "8 to 63 characters, or 64 hex digits"
            }));
            for row in 1..self.row_count() {
                content = content.push(self.key_row(row, busy, height, gap, width));
            }
        }

        container(container(content).max_width(680))
            .center_x(Fill)
            .height(Fill)
            .padding(padding as u16)
            .style(|_| container::Style::default().background(Color::BLACK))
            .into()
    }

    fn key_row(
        &self,
        row: usize,
        busy: bool,
        height: u32,
        gap: u32,
        width: u32,
    ) -> Element<'_, Input> {
        let len = self.row_len(row).max(1) as u32;
        let key_width = (width.saturating_sub(gap * (len - 1)) / len).clamp(12, 340);
        let mut keys = iced::widget::Row::new().spacing(gap).width(Fill);
        for column in 0..self.row_len(row) {
            let Some(key) = self.key(row, column) else {
                continue;
            };
            let selected = (self.row, self.column) == (row, column);
            let enabled = !busy && (key != Key::Connect || self.can_connect());
            let active = key == Key::Symbols && self.symbols;
            let control = mouse_area(ui::lit(
                container(ui::plated_by(
                    text(key.label(self))
                        .size(if height > 30 { 18 } else { 15 })
                        .into(),
                    selected,
                    6,
                ))
                .center_x(Fill)
                .center_y(height)
                .style(move |_| key_style(enabled, selected, active))
                .into(),
                selected.then(|| dots::patch(key_width, height)),
                height,
            ));
            // Resolve the key on press, not after a layout change during release.
            keys = keys.push(if enabled {
                control
                    .on_press(Input::Press {
                        row,
                        column,
                        shifted: self.shifted,
                        symbols: self.symbols,
                    })
                    .interaction(iced::mouse::Interaction::Pointer)
            } else {
                control
            });
        }
        keys.into()
    }
}

fn printable(byte: u8) -> bool {
    (b' '..=b'~').contains(&byte)
}

fn caption<'a>(label: &'static str) -> iced::widget::Text<'a> {
    text(label).size(14).color(MUTED)
}

fn key_style(enabled: bool, selected: bool, active: bool) -> container::Style {
    let color = match (enabled, selected) {
        (false, _) => INACTIVE,
        (true, true) => FOCUS_TEXT,
        (true, false) => TEXT,
    };
    container::Style {
        background: (active && !selected).then(|| HOVER_SURFACE.into()),
        text_color: Some(color),
        border: Border::default().rounded(8),
        ..container::Style::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_back_selection_and_open_network_confirmation() {
        let mut form = Form::new("Open Wi-Fi".into(), false);
        assert!(matches!(form.update(Input::Select), Outcome::Cancel));
        assert!(matches!(
            form.update(Input::Type("do not store".into())),
            Outcome::None
        ));
        form.update(Input::Down);
        form.update(Input::Right);
        assert!(matches!(
            form.update(Input::Select),
            Outcome::Submit(value) if value.is_empty()
        ));
        assert!(matches!(form.update(Input::Select), Outcome::Cancel));
    }

    #[test]
    fn remote_enters_uppercase_symbols_and_space_then_erases() {
        let mut form = Form::new("Test Wi-Fi".into(), true);
        let enter = |form: &mut Form, inputs| {
            for input in inputs {
                assert!(matches!(form.update(input), Outcome::None));
            }
        };
        enter(
            &mut form,
            vec![
                Input::Down,
                Input::Select, // e
                Input::Down,
                Input::Down,
                Input::Down,
                Input::Left,
                Input::Down,
                Input::Select, // Shift
                Input::Up,
                Input::Select, // 2
                Input::Up,
                Input::Select, // X
                Input::Down,
                Input::Down,
                Input::Select, // Symbols
                Input::Up,
                Input::Left,
                Input::Select, // _
                Input::Down,
                Input::Right,
                Input::Select, // Space
                Input::Right,
                Input::Select, // Erase
            ],
        );
        assert_eq!(form.password, "e2X_");
        assert_eq!(form.mask(), "••••  (4)");
        assert!(matches!(form.update(Input::Back), Outcome::Cancel));
        assert!(form.password.is_empty());
    }

    #[test]
    fn remote_keyboard_covers_every_printable_ascii_character() {
        let mut form = Form::new("Test Wi-Fi".into(), true);
        let mut available = [false; 128];
        for (shifted, symbols) in [(false, false), (true, false), (false, true)] {
            form.shifted = shifted;
            form.symbols = symbols;
            for row in 1..form.row_count() {
                for column in 0..form.row_len(row) {
                    match form.key(row, column) {
                        Some(Key::Character(character)) => available[character as usize] = true,
                        Some(Key::Space) => available[b' ' as usize] = true,
                        _ => {}
                    }
                }
            }
        }
        for byte in 0u8..=127 {
            assert_eq!(available[usize::from(byte)], printable(byte));
        }
    }

    #[test]
    fn remote_enters_a_password_and_explicitly_connects() {
        let mut form = Form::new("Test Wi-Fi".into(), true);
        form.update(Input::Down);
        for _ in 0..8 {
            assert!(matches!(form.update(Input::Select), Outcome::None));
        }
        form.update(Input::Up);
        form.update(Input::Right);
        assert!(matches!(
            form.update(Input::Select),
            Outcome::Submit(value) if value == "eeeeeeee"
        ));
        assert!(form.password.is_empty());
    }

    #[test]
    fn protected_connect_validates_and_drains_password() {
        let mut form = Form::new("Test Wi-Fi".into(), true);
        form.update(Input::Right);
        assert!(matches!(form.update(Input::Select), Outcome::None));
        form.update(Input::Type("test123".into()));
        assert!(matches!(form.update(Input::Select), Outcome::None));
        form.update(Input::Type(" é".into()));
        assert!(matches!(form.update(Input::Select), Outcome::None));
        form.update(Input::Type("4".into()));
        assert!(matches!(
            form.update(Input::Select),
            Outcome::Submit(value) if value == "test1234"
        ));
        assert!(form.password.is_empty());
        assert!(matches!(form.update(Input::Select), Outcome::Cancel));

        form.update(Input::Right);
        form.update(Input::Type("g".repeat(64)));
        assert!(matches!(form.update(Input::Select), Outcome::None));
        form.update(Input::Type("X".into()));
        assert_eq!(form.password.len(), 64);
        form.update(Input::Erase);
        assert!(matches!(
            form.update(Input::Select),
            Outcome::Submit(value) if value == "g".repeat(63)
        ));

        form.update(Input::Right);
        form.update(Input::Type("aF".repeat(32)));
        assert!(matches!(
            form.update(Input::Select),
            Outcome::Submit(value) if value == "aF".repeat(32)
        ));
    }

    #[test]
    fn sae_connect_accepts_one_character_and_sixty_four_non_hex_characters() {
        let mut form = Form::new("Test Wi-Fi".into(), true).with_sae();
        form.update(Input::Right);
        assert!(matches!(form.update(Input::Select), Outcome::None));
        form.update(Input::Type("é".into()));
        assert!(matches!(form.update(Input::Select), Outcome::None));
        form.update(Input::Type("!".into()));
        assert!(matches!(
            form.update(Input::Select),
            Outcome::Submit(value) if value == "!"
        ));

        form.update(Input::Right);
        form.update(Input::Type("g".repeat(64)));
        assert!(matches!(
            form.update(Input::Select),
            Outcome::Submit(value) if value == "g".repeat(64)
        ));
    }

    #[test]
    fn pointer_key_from_a_previous_layout_is_ignored_and_debug_redacts_text() {
        let mut form = Form::new("Test Wi-Fi".into(), true);
        let press = Input::Press {
            row: 1,
            column: 0,
            shifted: false,
            symbols: false,
        };
        form.shifted = true;
        form.update(press.clone());
        assert!(form.password.is_empty());
        assert_eq!(format!("{press:?}"), "Press");
        assert_eq!(
            format!("{:?}", Input::Type("synthetic-only".into())),
            "Type([redacted])"
        );
    }
}
