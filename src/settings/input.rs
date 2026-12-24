//! Keyboard, touchpad and mouse settings, saved in Niri's configuration.

use std::fs;

use kdl::{KdlEntry, KdlNode, KdlValue};

use super::niri::{self, Config};
use super::{Choice, Row};

const LAYOUTS: &str = "/usr/share/X11/xkb/rules/evdev.lst";
const SPEEDS: &[(f64, &str)] = &[
    (-0.6, "Slowest"),
    (-0.3, "Slow"),
    (0.0, "Normal"),
    (0.3, "Fast"),
    (0.6, "Fastest"),
];
const SCROLLS: &[(f64, &str)] = &[
    (0.5, "Half"),
    (0.75, "Slow"),
    (1.0, "Normal"),
    (1.5, "Fast"),
    (2.0, "Double"),
];
const DELAYS: &[(f64, &str)] = &[
    (200.0, "Very short"),
    (300.0, "Short"),
    (450.0, "Medium"),
    (600.0, "Normal"),
    (900.0, "Long"),
];
const RATES: &[(f64, &str)] = &[
    (15.0, "Slow"),
    (25.0, "Normal"),
    (40.0, "Fast"),
    (60.0, "Very fast"),
];
const CAPS: &[(&str, &str)] = &[
    ("", "Caps Lock"),
    ("ctrl:nocaps", "Control"),
    ("caps:escape", "Escape"),
];

#[derive(Clone, Copy)]
enum Kind {
    Flag,
    /// The value when unset, and what to offer.
    Number(f64, &'static [(f64, &'static str)]),
    /// An empty word leaves it unset.
    Word(&'static [(&'static str, &'static str)]),
    Layout,
    Caps,
}

struct Control {
    group: &'static str,
    label: &'static str,
    /// Niri replaces these sections whole, except for the keyboard.
    section: &'static [&'static str],
    name: &'static str,
    kind: Kind,
}

const fn control(
    group: &'static str,
    label: &'static str,
    section: &'static [&'static str],
    name: &'static str,
    kind: Kind,
) -> Control {
    Control {
        group,
        label,
        section,
        name,
        kind,
    }
}

const XKB: &[&str] = &["keyboard", "xkb"];
const KEYBOARD: &[&str] = &["keyboard"];
const TOUCHPAD: &[&str] = &["touchpad"];
const MOUSE: &[&str] = &["mouse"];
const TRACKPOINT: &[&str] = &["trackpoint"];

const CONTROLS: &[Control] = &[
    control("Keyboard", "Layout", XKB, "layout", Kind::Layout),
    control("Keyboard", "Caps Lock key", XKB, "options", Kind::Caps),
    control(
        "Keyboard",
        "Delay before repeating",
        KEYBOARD,
        "repeat-delay",
        Kind::Number(600.0, DELAYS),
    ),
    control(
        "Keyboard",
        "Repeat speed",
        KEYBOARD,
        "repeat-rate",
        Kind::Number(25.0, RATES),
    ),
    control(
        "Keyboard",
        "Num Lock on at login",
        KEYBOARD,
        "numlock",
        Kind::Flag,
    ),
    control("Touchpad", "Tap to click", TOUCHPAD, "tap", Kind::Flag),
    control(
        "Touchpad",
        "Natural scrolling",
        TOUCHPAD,
        "natural-scroll",
        Kind::Flag,
    ),
    control(
        "Touchpad",
        "Ignore while typing",
        TOUCHPAD,
        "dwt",
        Kind::Flag,
    ),
    control(
        "Touchpad",
        "Off when a mouse is connected",
        TOUCHPAD,
        "disabled-on-external-mouse",
        Kind::Flag,
    ),
    control(
        "Touchpad",
        "Right-click",
        TOUCHPAD,
        "click-method",
        Kind::Word(&[
            ("", "Automatic"),
            ("clickfinger", "Press with two fingers"),
            ("button-areas", "Press the bottom right"),
        ]),
    ),
    control(
        "Touchpad",
        "Pointer speed",
        TOUCHPAD,
        "accel-speed",
        Kind::Number(0.0, SPEEDS),
    ),
    control(
        "Touchpad",
        "Scroll speed",
        TOUCHPAD,
        "scroll-factor",
        Kind::Number(1.0, SCROLLS),
    ),
    control(
        "Mouse",
        "Natural scrolling",
        MOUSE,
        "natural-scroll",
        Kind::Flag,
    ),
    control(
        "Mouse",
        "Pointer speed",
        MOUSE,
        "accel-speed",
        Kind::Number(0.0, SPEEDS),
    ),
    control(
        "Mouse",
        "Acceleration",
        MOUSE,
        "accel-profile",
        Kind::Word(&[("", "Automatic"), ("adaptive", "On"), ("flat", "Off")]),
    ),
    control(
        "Mouse",
        "Scroll speed",
        MOUSE,
        "scroll-factor",
        Kind::Number(1.0, SCROLLS),
    ),
    control(
        "TrackPoint",
        "Pointer speed",
        TRACKPOINT,
        "accel-speed",
        Kind::Number(0.0, SPEEDS),
    ),
];

pub(super) fn rows() -> Result<Vec<Row>, String> {
    let config = Config::load()?;
    if !config.saves(niri::INPUT) {
        return Err("Run “tivi setup” once to change these here.".into());
    }
    let layouts = layouts(&fs::read_to_string(LAYOUTS).unwrap_or_default());
    Ok(CONTROLS
        .iter()
        .map(|control| control.row(&config, &layouts))
        .collect())
}

pub(super) fn set(id: &str) -> Result<(), String> {
    let config = Config::load()?;
    let layouts = layouts(&fs::read_to_string(LAYOUTS).unwrap_or_default());
    let gone = "This setting is no longer available.";
    let (control, value) = CONTROLS
        .iter()
        .find_map(|control| Some((control, id.strip_prefix(&control.id())?.strip_prefix('=')?)))
        .ok_or(gone)?;
    if !control.row(&config, &layouts).permits(id) {
        return Err(gone.into());
    }
    control.save(&config, value)
}

impl Control {
    fn id(&self) -> String {
        format!("{}/{}", self.section.join("/"), self.name)
    }

    /// The value as it is written in a choice's id.
    fn current(&self, config: &Config) -> String {
        let node = if self.section == KEYBOARD {
            // Niri combines these one by one.
            config.input(&[KEYBOARD, &[self.name]].concat())
        } else {
            let section = config.input(self.section);
            section.and_then(|section| niri::child(section, self.name))
        };
        let value = node.and_then(niri::argument);
        match self.kind {
            Kind::Flag => {
                let on = node.is_some() && value.and_then(KdlValue::as_bool) != Some(false);
                on.to_string()
            }
            Kind::Number(unset, _) => value.and_then(number).unwrap_or(unset).to_string(),
            Kind::Word(_) | Kind::Layout => value
                .and_then(KdlValue::as_string)
                .unwrap_or_default()
                .into(),
            Kind::Caps => {
                let options = value.and_then(KdlValue::as_string).unwrap_or_default();
                let known = options
                    .split(',')
                    .map(str::trim)
                    .find(|option| caps(option));
                known.unwrap_or_default().into()
            }
        }
    }

    fn row(&self, config: &Config, layouts: &[(String, String)]) -> Row {
        let current = self.current(config);
        let words = |choices: &[(&str, &str)]| -> Vec<(String, String)> {
            choices
                .iter()
                .map(|(value, label)| ((*value).into(), (*label).into()))
                .collect()
        };
        let mut offered = match self.kind {
            Kind::Flag => words(&[("true", "On"), ("false", "Off")]),
            Kind::Number(_, choices) => choices
                .iter()
                .map(|(value, label)| (value.to_string(), (*label).to_owned()))
                .collect(),
            Kind::Word(choices) => words(choices),
            Kind::Caps => words(CAPS),
            Kind::Layout => layouts.to_vec(),
        };
        if !offered.iter().any(|(value, _)| *value == current) {
            // Set by hand to something else.
            offered.insert(0, (current.clone(), current.clone()));
        }
        let id = self.id();
        let value = offered
            .iter()
            .find(|(value, _)| *value == current)
            .map_or_else(String::new, |(_, label)| label.clone());
        let choices = offered
            .into_iter()
            .map(|(value, label)| {
                let now = value == current;
                Choice::new(format!("{id}={value}"), label, now)
            })
            .collect();
        Row::new(id, self.group, self.label, value, true).with_choices(choices)
    }

    fn save(&self, config: &Config, value: &str) -> Result<(), String> {
        let entries: Option<Vec<KdlEntry>> = match self.kind {
            // Only a flag of the keyboard needs to say that it is off.
            Kind::Flag if value == "true" => Some(Vec::new()),
            Kind::Flag => (self.section == KEYBOARD).then(|| vec![false.into()]),
            Kind::Number(..) => {
                let number: f64 = value.parse().map_err(|_| "This is not a number.")?;
                Some(vec![if number.fract() == 0.0 {
                    KdlValue::Base10(number as i64).into()
                } else {
                    number.into()
                }])
            }
            Kind::Word(_) | Kind::Layout => (!value.is_empty()).then(|| vec![value.into()]),
            Kind::Caps => {
                let section = config.input(self.section);
                let old = section
                    .and_then(|section| niri::child(section, self.name))
                    .and_then(niri::argument)
                    .and_then(KdlValue::as_string)
                    .unwrap_or_default();
                let options: Vec<_> = old
                    .split(',')
                    .map(str::trim)
                    .filter(|option| !caps(option))
                    .chain([value])
                    .filter(|option| !option.is_empty())
                    .collect();
                (!options.is_empty()).then(|| vec![options.join(",").into()])
            }
        };
        if self.section == KEYBOARD {
            let mut node = KdlNode::new(self.name);
            for entry in entries.unwrap_or_default() {
                node.push(entry);
            }
            return config.save_input(KEYBOARD, node);
        }
        let (name, outer) = self
            .section
            .split_last()
            .expect("every control has a section");
        let mut section = config
            .input(self.section)
            .cloned()
            .unwrap_or_else(|| KdlNode::new(*name));
        niri::set(&mut section, self.name, entries);
        if matches!(self.kind, Kind::Layout) {
            // A variant belongs to the layout it was set for.
            niri::set(&mut section, "variant", None);
        }
        config.save_input(outer, section)
    }
}

fn caps(option: &str) -> bool {
    option.starts_with("caps:") || option == "ctrl:nocaps"
}

fn number(value: &KdlValue) -> Option<f64> {
    value.as_f64().or(value.as_i64().map(|value| value as f64))
}

/// Layout codes and names, by name.
fn layouts(list: &str) -> Vec<(String, String)> {
    let mut layouts: Vec<_> = list
        .lines()
        .skip_while(|line| line.trim() != "! layout")
        .skip(1)
        .take_while(|line| !line.starts_with('!'))
        .filter_map(|line| line.trim().split_once(char::is_whitespace))
        .filter(|(code, _)| *code != "custom")
        .map(|(code, name)| (code.to_owned(), name.trim().to_owned()))
        .collect();
    layouts.sort_by(|a, b| a.1.cmp(&b.1));
    layouts.insert(0, (String::new(), "System default".into()));
    layouts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layouts_come_from_their_section_only() {
        let list = "! model\n  pc86 Generic\n\n! layout\n  us              English (US)\n  de              German\n  custom          Mine\n\n! variant\n  chr us: Cherokee\n";
        let names: Vec<_> = layouts(list).into_iter().map(|(code, _)| code).collect();
        assert_eq!(names, ["", "us", "de"]);
    }

    #[test]
    fn controls_have_their_own_ids_and_a_default_to_return_to() {
        let mut ids: Vec<_> = CONTROLS.iter().map(Control::id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), CONTROLS.len());
        for control in CONTROLS {
            if let Kind::Number(unset, choices) = control.kind {
                assert!(choices.iter().any(|(value, _)| *value == unset));
            }
        }
    }
}
