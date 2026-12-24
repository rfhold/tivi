use std::{collections::BTreeMap, future::Future, process::Stdio, sync::Arc, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

use kdl::{KdlEntry, KdlNode};

use super::niri::{self as saved, Config};
use super::{Choice, Row};

const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const READ_TIMEOUT: Duration = Duration::from_millis(750);
const VERIFY_INTERVAL: Duration = Duration::from_millis(100);
const VERIFY_ATTEMPTS: usize = 4;
const SCALES: [f64; 7] = [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0];

type Outputs = BTreeMap<String, Output>;

#[derive(Debug, Deserialize)]
struct Output {
    name: String,
    #[serde(flatten)]
    identity: Identity,
    modes: Vec<Mode>,
    current_mode: Option<usize>,
    #[serde(default)]
    is_custom_mode: bool,
    logical: Option<Logical>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Identity {
    make: String,
    model: String,
    serial: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Logical {
    #[serde(flatten)]
    at: Place,
    width: i32,
    height: i32,
    scale: f64,
    transform: Turn,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Place {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
enum Turn {
    Normal,
    #[serde(rename = "90")]
    Left,
    #[serde(rename = "180")]
    Over,
    #[serde(rename = "270")]
    Right,
    Flipped,
    Flipped90,
    Flipped180,
    Flipped270,
}

impl Turn {
    const OFFERED: [Self; 4] = [Self::Normal, Self::Right, Self::Over, Self::Left];

    fn argument(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Left => "90",
            Self::Over => "180",
            Self::Right => "270",
            Self::Flipped => "flipped",
            Self::Flipped90 => "flipped-90",
            Self::Flipped180 => "flipped-180",
            Self::Flipped270 => "flipped-270",
        }
    }

    /// Niri turns the picture counter-clockwise.
    fn label(self) -> &'static str {
        match self {
            Self::Normal => "None",
            Self::Left => "Quarter turn left",
            Self::Over => "Upside down",
            Self::Right => "Quarter turn right",
            _ => "Mirrored",
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Mode {
    width: u16,
    height: u16,
    refresh_rate: u32,
}

impl Mode {
    fn resolution(self) -> (u16, u16) {
        (self.width, self.height)
    }

    fn valid(self) -> bool {
        self.width > 0 && self.height > 0 && self.refresh_rate > 0
    }

    fn argument(self) -> String {
        format!(
            "{}x{}@{}.{:03}",
            self.width,
            self.height,
            self.refresh_rate / 1000,
            self.refresh_rate % 1000
        )
    }

    fn resolution_label(self) -> String {
        format!("{} × {}", self.width, self.height)
    }

    fn refresh_label(self) -> String {
        let rate = format!(
            "{}.{:03}",
            self.refresh_rate / 1000,
            self.refresh_rate % 1000
        );
        format!("{} Hz", rate.trim_end_matches('0').trim_end_matches('.'))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
enum Change {
    Mode { original: Mode, target: Mode },
    Scale { original: f64, target: f64 },
    Turn { original: Turn, target: Turn },
    Place { original: Place, target: Place },
}

#[derive(Clone, Debug)]
pub(crate) struct Preview {
    output: String,
    identity: Arc<Identity>,
    change: Change,
    uncertain: bool,
}

#[derive(Debug)]
pub(crate) struct PreviewError {
    pub(crate) message: String,
    pub(crate) recovery: Option<Box<Preview>>,
}

#[derive(Clone, Debug)]
pub(crate) enum RevertError {
    NoLongerApplicable(String),
    Retry(String),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Seen {
    Original,
    Target,
    Other,
    Unknown,
}

impl Change {
    fn observed(self, output: &Output) -> Seen {
        fn compare<T: PartialEq>(actual: Option<T>, original: T, target: T) -> Seen {
            match actual {
                Some(actual) if actual == original => Seen::Original,
                Some(actual) if actual == target => Seen::Target,
                Some(_) => Seen::Other,
                None => Seen::Unknown,
            }
        }
        match self {
            Self::Mode { .. } if output.is_custom_mode => Seen::Other,
            Self::Mode { original, target } => compare(output.advertised_mode(), original, target),
            Self::Scale { original, target } => compare(output.scale(), original, target),
            Self::Turn { original, target } => {
                let turn = output.logical.as_ref().map(|logical| logical.transform);
                compare(turn, original, target)
            }
            Self::Place { original, target } => compare(
                output.logical.as_ref().map(|logical| logical.at),
                original,
                target,
            ),
        }
    }

    fn can_restore(self, output: &Output) -> bool {
        output.active()
            && match self {
                Self::Mode { original, .. } => {
                    !output.is_custom_mode && output.modes.contains(&original)
                }
                Self::Scale { .. } | Self::Turn { .. } | Self::Place { .. } => true,
            }
    }

    async fn set(self, output: &str, restore: bool) -> Result<(), String> {
        let (action, argument) = match self {
            Self::Mode { original, target } => {
                ("mode", (if restore { original } else { target }).argument())
            }
            Self::Scale { original, target } => (
                "scale",
                (if restore { original } else { target }).to_string(),
            ),
            Self::Turn { original, target } => (
                "transform",
                (if restore { original } else { target })
                    .argument()
                    .to_owned(),
            ),
            Self::Place { original, target } => {
                let place = if restore { original } else { target };
                let (x, y) = (place.x.to_string(), place.y.to_string());
                return niri(&["output", output, "position", "set", "--", &x, &y])
                    .await
                    .map(|_| ());
            }
        };
        niri(&["output", output, action, &argument])
            .await
            .map(|_| ())
    }
}

impl Output {
    fn active(&self) -> bool {
        self.logical.is_some()
    }

    fn mode(&self) -> Option<Mode> {
        self.active()
            .then(|| self.current_mode.and_then(|index| self.modes.get(index)))
            .flatten()
            .copied()
            .filter(|mode| mode.valid())
    }

    fn advertised_mode(&self) -> Option<Mode> {
        if self.is_custom_mode {
            None
        } else {
            self.mode()
        }
    }

    fn scale(&self) -> Option<f64> {
        self.logical
            .as_ref()
            .map(|logical| logical.scale)
            .filter(|scale| scale.is_finite() && *scale > 0.0)
    }

    fn resolutions(&self, current: Mode) -> impl Iterator<Item = Mode> {
        let mut modes = BTreeMap::new();
        let rank = |mode: Mode| {
            (
                mode.refresh_rate.abs_diff(current.refresh_rate),
                mode.refresh_rate,
            )
        };
        for mode in self.modes.iter().copied().filter(|mode| mode.valid()) {
            let best = modes.entry(mode.resolution()).or_insert(mode);
            if rank(mode) < rank(*best) {
                *best = mode;
            }
        }
        modes.into_values().rev()
    }

    fn refresh_rates(&self, current: Mode) -> impl Iterator<Item = Mode> {
        let mut modes: Vec<_> = self
            .modes
            .iter()
            .copied()
            .filter(|mode| mode.valid() && mode.resolution() == current.resolution())
            .collect();
        modes.sort_unstable_by_key(|mode| mode.refresh_rate);
        modes.dedup();
        modes.into_iter()
    }

    /// Where this display would go beside another, touching and centred.
    fn beside<'a>(&'a self, outputs: &'a Outputs) -> impl Iterator<Item = (String, Place)> + 'a {
        let me = self.logical.as_ref();
        outputs
            .values()
            .filter(|other| other.name != self.name)
            .filter_map(move |other| Some((other, other.logical.as_ref()?, me?)))
            .flat_map(|(other, there, me)| {
                let x = there.at.x + (there.width - me.width) / 2;
                let y = there.at.y + (there.height - me.height) / 2;
                [
                    ("Left of", there.at.x - me.width, y),
                    ("Right of", there.at.x + there.width, y),
                    ("Above", x, there.at.y - me.height),
                    ("Below", x, there.at.y + there.height),
                ]
                .map(|(side, x, y)| (format!("{side} {}", other.title()), Place { x, y }))
            })
    }

    /// What a person would call it.
    fn title(&self) -> String {
        if self.built_in() {
            "Built-in display".into()
        } else if self.identity.model == "Unknown" {
            self.name.clone()
        } else {
            self.identity.model.clone()
        }
    }

    fn built_in(&self) -> bool {
        ["eDP", "LVDS", "DSI"]
            .iter()
            .any(|kind| self.name.starts_with(kind))
    }

    /// Connectors change between logins, so the display itself is named.
    fn saved_name(&self) -> String {
        let Identity {
            make,
            model,
            serial,
        } = &self.identity;
        if make == "Unknown" && model == "Unknown" && serial.is_none() {
            return self.name.clone();
        }
        format!("{make} {model} {}", serial.as_deref().unwrap_or("Unknown"))
    }

    /// Its whole entry for Niri's configuration, starting from the one in use.
    fn entry(&self, old: Option<&KdlNode>, place: bool) -> KdlNode {
        let mut entry = KdlNode::new("output");
        entry.push(self.saved_name());
        if let Some(children) = old.and_then(KdlNode::children) {
            entry.set_children(children.clone());
        }
        let one = |value: KdlEntry| Some(vec![value]);
        if let Some(mode) = self.advertised_mode() {
            saved::set(&mut entry, "mode", one(mode.argument().into()));
        }
        if let Some(logical) = &self.logical {
            saved::set(&mut entry, "scale", one(logical.scale.into()));
            saved::set(
                &mut entry,
                "transform",
                one(logical.transform.argument().into()),
            );
            if place {
                let Place { x, y } = logical.at;
                saved::set(
                    &mut entry,
                    "position",
                    Some(vec![
                        KdlEntry::new_prop("x", i64::from(x)),
                        KdlEntry::new_prop("y", i64::from(y)),
                    ]),
                );
            }
        }
        entry
    }

    fn choices(&self, control: Control, outputs: &Outputs) -> Vec<(Choice, Change)> {
        let mode = self.mode();
        let scale = self.scale();
        let choice = |label: String, current, change| {
            let id = json!([
                control.id(),
                self.name,
                self.identity,
                mode,
                scale,
                self.is_custom_mode,
                change
            ])
            .to_string();
            (Choice::new(id, label, current), change)
        };
        match control {
            Control::Resolution | Control::Refresh => {
                let Some(original) = self.advertised_mode() else {
                    return Vec::new();
                };
                let mode_choice = |target| {
                    choice(
                        control.mode_label(target),
                        original == target,
                        Change::Mode { original, target },
                    )
                };
                if control == Control::Resolution {
                    self.resolutions(original).map(mode_choice).collect()
                } else {
                    self.refresh_rates(original).map(mode_choice).collect()
                }
            }
            Control::Turn => {
                let Some(original) = self.logical.as_ref().map(|logical| logical.transform) else {
                    return Vec::new();
                };
                let mut turns = Turn::OFFERED.to_vec();
                if !turns.contains(&original) {
                    turns.insert(0, original);
                }
                turns
                    .into_iter()
                    .map(|target| {
                        choice(
                            target.label().into(),
                            original == target,
                            Change::Turn { original, target },
                        )
                    })
                    .collect()
            }
            Control::Place => {
                let Some(original) = self.logical.as_ref().map(|logical| logical.at) else {
                    return Vec::new();
                };
                self.beside(outputs)
                    .map(|(label, target)| {
                        choice(
                            label,
                            original == target,
                            Change::Place { original, target },
                        )
                    })
                    .collect()
            }
            Control::Scale => {
                let Some(original) = scale else {
                    return Vec::new();
                };
                let mut scales = SCALES.to_vec();
                if let Err(index) = scales.binary_search_by(|scale| scale.total_cmp(&original)) {
                    // A scale set outside Tivi still needs a current picker entry.
                    scales.insert(index, original);
                }
                scales
                    .into_iter()
                    .map(|target| {
                        choice(
                            scale_label(target),
                            original == target,
                            Change::Scale { original, target },
                        )
                    })
                    .collect()
            }
        }
    }

    fn controls(&self, distinguish: bool, outputs: &Outputs) -> [Row; 5] {
        Control::ALL.map(|control| {
            let (group, label, value) = match control {
                Control::Resolution => (
                    "Output mode",
                    "Resolution",
                    self.mode().map(Mode::resolution_label),
                ),
                Control::Refresh => (
                    "Output mode",
                    "Refresh rate",
                    self.mode().map(Mode::refresh_label),
                ),
                Control::Scale => (
                    "Interface",
                    "Interface scale",
                    self.scale().map(scale_label),
                ),
                Control::Turn => (
                    "Output mode",
                    "Rotation",
                    self.logical
                        .as_ref()
                        .map(|logical| logical.transform.label().to_owned()),
                ),
                Control::Place => (
                    "Output mode",
                    "Position",
                    self.logical.as_ref().map(|logical| {
                        self.beside(outputs)
                            .find(|(_, place)| *place == logical.at)
                            .map_or_else(|| "Custom".to_owned(), |(label, _)| label)
                    }),
                ),
            };
            let label = if distinguish {
                format!("{label} ({})", self.title())
            } else {
                label.to_owned()
            };
            let choices: Vec<_> = self
                .choices(control, outputs)
                .into_iter()
                .map(|(choice, _)| choice)
                .collect();
            Row::new(
                format!("{}:{}", control.id(), self.name),
                group,
                label,
                value.unwrap_or_else(|| "Unavailable".into()),
                !choices.is_empty(),
            )
            .with_choices(choices)
        })
    }
}

fn scale_label(scale: f64) -> String {
    format!("{}%", (scale * 1000.0).round() / 10.0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Resolution,
    Refresh,
    Turn,
    Place,
    Scale,
}

impl Control {
    const ALL: [Self; 5] = [
        Self::Resolution,
        Self::Refresh,
        Self::Turn,
        Self::Place,
        Self::Scale,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Resolution => "resolution",
            Self::Refresh => "refresh",
            Self::Scale => "scale",
            Self::Turn => "turn",
            Self::Place => "place",
        }
    }

    fn mode_label(self, mode: Mode) -> String {
        match self {
            Self::Resolution => mode.resolution_label(),
            Self::Refresh => mode.refresh_label(),
            Self::Scale | Self::Turn | Self::Place => unreachable!(),
        }
    }
}

pub(super) async fn rows() -> Result<Vec<Row>, String> {
    let outputs = query_outputs().await?;
    if outputs.is_empty() {
        return Err("Niri reported no connected outputs.".into());
    }
    let mut modes = Vec::new();
    let mut scales = Vec::new();
    for output in outputs.values() {
        let [resolution, refresh, turn, place, scale] =
            output.controls(outputs.len() > 1, &outputs);
        modes.push(Row::new(
            format!("output:{}", output.name),
            "Output mode",
            "Output",
            if output.active() {
                output.title()
            } else {
                format!("{} (off)", output.title())
            },
            false,
        ));
        if !output.active() {
            continue;
        }
        modes.extend([resolution, refresh, turn]);
        if !place.choices.is_empty() {
            modes.push(place);
        }
        scales.push(scale);
    }
    modes.extend(scales);
    Ok(modes)
}

fn select_preview(outputs: &Outputs, id: &str) -> Option<Preview> {
    outputs.values().find_map(|output| {
        Control::ALL
            .into_iter()
            .flat_map(|control| output.choices(control, outputs))
            .find(|(choice, _)| !choice.current && choice.id == id)
            .map(|(_, change)| Preview {
                output: output.name.clone(),
                identity: Arc::new(output.identity.clone()),
                change,
                uncertain: true,
            })
    })
}

pub(super) async fn preview(id: &str) -> Result<Preview, PreviewError> {
    let outputs = query_outputs().await.map_err(|message| PreviewError {
        message,
        recovery: None,
    })?;
    let mut preview = select_preview(&outputs, id).ok_or_else(|| PreviewError {
        message: "This display control is no longer available.".into(),
        recovery: None,
    })?;
    let applied = async {
        preview
            .change
            .set(&preview.output, false)
            .await
            .map_err(RevertError::Retry)?;
        observe(&preview, Some(Seen::Target), query_outputs).await?;
        Ok(())
    }
    .await;
    match applied {
        Ok(()) => {
            preview.uncertain = false;
            Ok(preview)
        }
        Err(RevertError::NoLongerApplicable(message)) => Err(PreviewError {
            message,
            recovery: None,
        }),
        Err(RevertError::Retry(error)) => {
            let (message, recovery) = match restore(&preview).await {
                Ok(()) => (format!("{error} Original display setting restored."), None),
                Err(RevertError::NoLongerApplicable(reason)) => (format!("{error} {reason}"), None),
                Err(RevertError::Retry(reason)) => (
                    format!("{error} Could not verify the display rollback: {reason}"),
                    Some(Box::new(preview)),
                ),
            };
            Err(PreviewError { message, recovery })
        }
    }
}

pub(super) async fn keep(preview: Preview) -> Result<(), String> {
    let outputs = query_outputs().await?;
    super::blocking(move || {
        let config = Config::load()?;
        if !config.saves(saved::DISPLAYS) {
            return Ok(());
        }
        let output = preview
            .output(&outputs)
            .ok_or("This display is gone, so the change was not saved.")?;
        let active = outputs.values().filter(|output| output.active()).count();
        save(&config, output, active > 1)?;
        // Niri keeps other displays where they were only if they say so too.
        if matches!(preview.change, Change::Place { .. }) {
            for other in outputs.values() {
                if other.active() && other.name != output.name {
                    save(&Config::load()?, other, true)?;
                }
            }
        }
        Ok(())
    })
    .await
}

fn save(config: &Config, output: &Output, place: bool) -> Result<(), String> {
    let name = output.saved_name();
    let names = [output.name.as_str(), name.as_str()];
    config.save_output(&names, output.entry(config.output(&names), place))
}

pub(super) async fn revert(preview: Preview) -> Result<(), RevertError> {
    restore(&preview).await
}

impl Preview {
    #[cfg(test)]
    pub(crate) fn fixture() -> Self {
        Self {
            output: "test-only-output".into(),
            identity: Arc::new(Identity {
                make: "test-only".into(),
                model: "test-only".into(),
                serial: None,
            }),
            change: Change::Scale {
                original: 1.0,
                target: 2.0,
            },
            uncertain: false,
        }
    }

    fn output<'a>(&self, outputs: &'a Outputs) -> Option<&'a Output> {
        outputs
            .get(&self.output)
            .filter(|output| output.identity == *self.identity)
    }
}

async fn restore(preview: &Preview) -> Result<(), RevertError> {
    restore_with(preview, query_outputs, || {
        preview.change.set(&preview.output, true)
    })
    .await
}

async fn restore_with<R, W>(
    preview: &Preview,
    mut read: impl FnMut() -> R + Send,
    write: impl FnOnce() -> W + Send,
) -> Result<(), RevertError>
where
    R: Future<Output = Result<Outputs, String>> + Send,
    W: Future<Output = Result<(), String>> + Send,
{
    let (seen, can_restore) = observe(preview, None, &mut read).await?;
    if seen == Seen::Original && !preview.uncertain {
        return Ok(());
    }
    if !can_restore {
        return Err(RevertError::NoLongerApplicable(
            "The original display setting is no longer available.".into(),
        ));
    }
    // Fence an ambiguous apply even if the verified output still shows the original value.
    let applied = write().await;
    match observe(preview, Some(Seen::Original), &mut read).await {
        Ok(_) if preview.uncertain && seen == Seen::Original => applied.map_err(RevertError::Retry),
        Ok(_) => Ok(()),
        Err(RevertError::Retry(error)) => Err(RevertError::Retry(applied.err().unwrap_or(error))),
        Err(error) => Err(error),
    }
}

async fn observe<R>(
    preview: &Preview,
    expected: Option<Seen>,
    mut read: impl FnMut() -> R + Send,
) -> Result<(Seen, bool), RevertError>
where
    R: Future<Output = Result<Outputs, String>> + Send,
{
    let mut reason = "Niri did not report the requested display setting.".to_owned();
    for attempt in 0..VERIFY_ATTEMPTS {
        if attempt > 0 {
            sleep(VERIFY_INTERVAL).await;
        }
        match timeout(READ_TIMEOUT, read()).await {
            Ok(Ok(outputs)) => {
                let Some(output) = preview.output(&outputs) else {
                    // Niri can retain the preview override across output hotplug.
                    reason = format!("Waiting for the original display on {}.", preview.output);
                    continue;
                };
                let seen = preview.change.observed(output);
                if seen == Seen::Other {
                    return Err(RevertError::NoLongerApplicable(
                        "The display setting changed outside this preview.".into(),
                    ));
                }
                if seen != Seen::Unknown && expected.is_none_or(|expected| expected == seen) {
                    return Ok((seen, preview.change.can_restore(output)));
                }
                reason = "Niri did not report the requested display setting.".into();
            }
            Ok(Err(error)) => reason = error,
            Err(_) => reason = "Reading the display state timed out.".into(),
        }
    }
    Err(RevertError::Retry(reason))
}

async fn query_outputs() -> Result<Outputs, String> {
    parse_outputs(&niri(&["outputs"]).await?)
}

fn parse_outputs(bytes: &[u8]) -> Result<Outputs, String> {
    let outputs: Outputs = serde_json::from_slice(bytes)
        .map_err(|error| format!("Niri returned invalid outputs: {error}"))?;
    if outputs
        .iter()
        .any(|(key, output)| *key != output.name || !valid_connector(key))
    {
        return Err("Niri returned an invalid output name.".into());
    }
    Ok(outputs)
}

fn valid_connector(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

async fn niri(args: &[&str]) -> Result<Vec<u8>, String> {
    let output = timeout(
        IPC_TIMEOUT,
        Command::new("niri")
            .args(["msg", "--json"])
            .args(args)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| "Niri display request timed out.".to_owned())?
    .map_err(|error| format!("Could not run Niri display request: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr.lines().find(|line| !line.trim().is_empty());
        return Err(detail.map_or_else(
            || format!("Niri display request failed: {}", output.status),
            |detail| format!("Niri display request failed: {}", detail.trim()),
        ));
    }
    Ok(output.stdout)
}

#[cfg(test)]
mod tests {
    use std::{
        collections::VecDeque,
        future::ready,
        sync::atomic::{AtomicUsize, Ordering},
    };

    use super::*;

    const FIXTURE: &str = r#"{
        "HDMI-A-1": {
            "name": "HDMI-A-1", "make": "Example", "model": "TV", "serial": null,
            "modes": [
                {"width":3840,"height":2160,"refresh_rate":60000,"is_preferred":true},
                {"width":3840,"height":2160,"refresh_rate":23976,"is_preferred":false},
                {"width":1920,"height":1080,"refresh_rate":59940,"is_preferred":false},
                {"width":1920,"height":1080,"refresh_rate":60000,"is_preferred":false},
                {"width":640,"height":480,"refresh_rate":60000,"is_preferred":false}
            ],
            "current_mode": 0,
            "logical": {"x":0,"y":0,"width":1920,"height":1080,"scale":2.0,"transform":"Normal"}
        }
    }"#;

    #[test]
    fn reports_actual_output_and_lists_exact_distinct_choices() {
        let mut outputs = fixture_at(0);
        let output = outputs.get_mut("HDMI-A-1").unwrap();
        output.modes.extend([
            output.modes[0],
            output.modes[1],
            Mode {
                width: 1280,
                height: 720,
                refresh_rate: 0,
            },
        ]);
        let [resolution, refresh, .., scale] = output.controls(false, &Outputs::new());
        assert_eq!(resolution.value, "3840 × 2160");
        assert_eq!(refresh.value, "60 Hz");
        assert_eq!(scale.value, "200%");
        assert_eq!(
            choice_labels(&resolution),
            [
                ("3840 × 2160", true),
                ("1920 × 1080", false),
                ("640 × 480", false)
            ]
        );
        assert_eq!(
            choice_labels(&refresh),
            [("23.976 Hz", false), ("60 Hz", true)]
        );
        assert_eq!(
            choice_labels(&scale),
            [
                ("100%", false),
                ("125%", false),
                ("150%", false),
                ("175%", false),
                ("200%", true),
                ("250%", false),
                ("300%", false),
            ]
        );
        assert_eq!(
            select_preview(&outputs, &resolution.choices[2].id)
                .unwrap()
                .change,
            Change::Mode {
                original: output_mode(&outputs, 0),
                target: output_mode(&outputs, 4),
            }
        );
        let change = select_preview(&outputs, &refresh.choices[0].id)
            .unwrap()
            .change;
        let Change::Mode { target, .. } = change else {
            panic!("refresh choices must apply an exact mode");
        };
        assert_eq!(target.argument(), "3840x2160@23.976");
        assert_eq!(
            select_preview(&outputs, &scale.choices[1].id)
                .unwrap()
                .change,
            Change::Scale {
                original: 2.0,
                target: 1.25,
            }
        );
        for row in [resolution, refresh, scale] {
            assert!(row.enabled);
            assert!(select_preview(&outputs, &row.id).is_none());
            let current = row.choices.iter().find(|choice| choice.current).unwrap();
            assert!(select_preview(&outputs, &current.id).is_none());
        }
    }

    #[test]
    fn chooses_the_closest_rate_with_lower_rate_as_tiebreaker_for_resolution() {
        let mut outputs = fixture_at(0);
        for (current_rate, target) in [(60000, 3), (59970, 2), (23976, 2)] {
            outputs.get_mut("HDMI-A-1").unwrap().modes[0].refresh_rate = current_rate;
            let [resolution, _, .., _] = outputs["HDMI-A-1"].controls(false, &Outputs::new());
            let id = &resolution.choices[1].id;
            assert_eq!(
                select_preview(&outputs, id).unwrap().change,
                Change::Mode {
                    original: output_mode(&outputs, 0),
                    target: output_mode(&outputs, target),
                }
            );
        }
    }

    #[test]
    fn preserves_current_custom_scale_as_a_noop_choice() {
        let mut outputs = fixture_at(0);
        outputs
            .get_mut("HDMI-A-1")
            .unwrap()
            .logical
            .as_mut()
            .unwrap()
            .scale = 1.6;
        let [_, _, .., scale] = outputs["HDMI-A-1"].controls(false, &Outputs::new());
        assert_eq!(scale.choices.len(), SCALES.len() + 1);
        assert_eq!(scale.value, "160%");
        let current = &scale.choices[3];
        assert_eq!(current.label, scale.value);
        assert!(current.current);
        assert!(select_preview(&outputs, &current.id).is_none());
    }

    fn choice_labels(row: &Row) -> Vec<(&str, bool)> {
        row.choices
            .iter()
            .map(|choice| (choice.label.as_str(), choice.current))
            .collect()
    }

    fn output_mode(outputs: &Outputs, index: usize) -> Mode {
        outputs["HDMI-A-1"].modes[index]
    }

    #[test]
    fn a_display_goes_beside_another_and_is_saved_by_name() {
        let mut outputs = fixture_at(0);
        let other = FIXTURE
            .replace("HDMI-A-1", "eDP-1")
            .replace("\"x\":0", "\"x\":1920")
            .replace(
                "\"width\":1920,\"height\":1080,\"scale\"",
                "\"width\":1000,\"height\":600,\"scale\"",
            );
        outputs.extend(parse_outputs(other.as_bytes()).unwrap());
        let laptop = &outputs["eDP-1"];
        let choices = laptop.choices(Control::Place, &outputs);
        let places: Vec<_> = choices
            .iter()
            .map(|(choice, change)| match change {
                Change::Place { target, .. } => (choice.label.as_str(), target.x, target.y),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            places,
            [
                ("Left of TV", -1000, 240),
                ("Right of TV", 1920, 240),
                ("Above TV", 460, -600),
                ("Below TV", 460, 1080),
            ]
        );
        let entry = laptop.entry(None, true).to_string();
        assert!(entry.contains("\"Example TV Unknown\""), "{entry}");
        assert!(entry.contains("position x=1920 y=0"), "{entry}");
        assert!(entry.contains("mode \"3840x2160@60.000\""), "{entry}");
        assert!(!laptop.entry(None, false).to_string().contains("position"));
    }

    #[test]
    fn keeps_parent_rows_stable_as_the_current_values_change() {
        let mut outputs = fixture_at(0);
        let rows = outputs["HDMI-A-1"].controls(false, &Outputs::new());
        let output = outputs.get_mut("HDMI-A-1").unwrap();
        output.current_mode = Some(2);
        output.logical.as_mut().unwrap().scale = 1.25;
        let updated = output.controls(true, &Outputs::new());
        for (before, after) in rows.iter().zip(&updated) {
            assert_eq!(before.id, after.id);
            assert_ne!(before.label, after.label);
        }
        for changed in [0, 1, 4] {
            assert_ne!(rows[changed].value, updated[changed].value);
        }
        assert_eq!(
            choice_labels(&updated[1]),
            [("59.94 Hz", true), ("60 Hz", false)]
        );
        assert_eq!(
            select_preview(&outputs, &updated[1].choices[1].id)
                .unwrap()
                .change,
            Change::Mode {
                original: output_mode(&outputs, 2),
                target: output_mode(&outputs, 3),
            }
        );
    }

    #[test]
    fn binds_each_choice_to_its_own_connector() {
        let mut outputs = fixture_at(0);
        let other = FIXTURE.replace("HDMI-A-1", "DP-1");
        outputs.extend(parse_outputs(other.as_bytes()).unwrap());
        let [resolution, _, .., _] = outputs["HDMI-A-1"].controls(true, &Outputs::new());
        let [other_resolution, _, .., _] = outputs["DP-1"].controls(true, &Outputs::new());
        assert_ne!(resolution.id, other_resolution.id);
        let id = &resolution.choices[1].id;
        assert_ne!(id, &other_resolution.choices[1].id);
        assert_eq!(select_preview(&outputs, id).unwrap().output, "HDMI-A-1");
        outputs.remove("HDMI-A-1");
        assert!(select_preview(&outputs, id).is_none());
    }

    #[test]
    fn reports_invalid_active_mode_as_unavailable_and_rejects_unsafe_names() {
        let bad_index = FIXTURE.replace("\"current_mode\": 0", "\"current_mode\": 42");
        let outputs = parse_outputs(bad_index.as_bytes()).unwrap();
        let [resolution, refresh, .., _] = outputs["HDMI-A-1"].controls(false, &Outputs::new());
        assert_eq!(resolution.value, "Unavailable");
        assert!(!resolution.enabled);
        assert!(!refresh.enabled);
        assert!(resolution.choices.is_empty());
        assert!(refresh.choices.is_empty());
        for name in ["--off", "HDMI A", "HDMI-A-1:scale", ""] {
            let input = FIXTURE.replace("HDMI-A-1", name);
            assert!(parse_outputs(input.as_bytes()).is_err(), "{name:?}");
        }
    }

    #[test]
    fn tracks_only_the_changed_attribute_and_same_output() {
        let mut outputs = parse_outputs(FIXTURE.as_bytes()).unwrap();
        let preview = refresh_preview();
        let change = preview.change;
        let output = outputs.get_mut("HDMI-A-1").unwrap();
        output.current_mode = Some(1);
        output.logical.as_mut().unwrap().scale = 1.25;
        assert!(change.observed(output) == Seen::Target);
        assert!(change.can_restore(output));
        output.identity.serial = Some("different".into());
        assert!(preview.output(&outputs).is_none());
    }

    #[test]
    fn disables_mode_previews_if_the_current_mode_is_custom() {
        let fixture = FIXTURE.replace(
            "\"current_mode\": 0",
            "\"current_mode\": 0, \"is_custom_mode\": true",
        );
        let outputs = parse_outputs(fixture.as_bytes()).unwrap();
        let [resolution, refresh, .., scale] = outputs["HDMI-A-1"].controls(false, &Outputs::new());
        assert_eq!(resolution.value, "3840 × 2160");
        assert!(!resolution.enabled);
        assert!(!refresh.enabled);
        assert!(resolution.choices.is_empty());
        assert!(refresh.choices.is_empty());
        assert!(scale.enabled);
    }

    fn fixture_at(mode: usize) -> Outputs {
        let mut outputs = parse_outputs(FIXTURE.as_bytes()).unwrap();
        outputs.get_mut("HDMI-A-1").unwrap().current_mode = Some(mode);
        outputs
    }

    fn refresh_preview() -> Preview {
        let outputs = fixture_at(0);
        let id = &outputs["HDMI-A-1"].controls(false, &Outputs::new())[1].choices[0].id;
        select_preview(&outputs, id).unwrap()
    }

    #[test]
    fn choice_ids_preserve_identity_text_and_reject_stale_state_and_targets() {
        let mut outputs = fixture_at(0);
        let output = outputs.get_mut("HDMI-A-1").unwrap();
        let model = "TV: \"historic\" \\ \n\u{0000}é";
        output.identity.model = model.into();
        let id = output.controls(false, &Outputs::new())[0].choices[1]
            .id
            .clone();
        let prefixed = format!("visit:{id}");
        let (_, id) = prefixed.split_once(':').unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(id).unwrap()[2]["model"],
            model
        );
        assert!(select_preview(&outputs, id).is_some());

        let output = outputs.get_mut("HDMI-A-1").unwrap();
        output.identity.model.push('!');
        assert!(select_preview(&outputs, id).is_none());
        let output = outputs.get_mut("HDMI-A-1").unwrap();
        output.identity.model = model.into();
        output.current_mode = Some(1);
        assert!(select_preview(&outputs, id).is_none());
        let output = outputs.get_mut("HDMI-A-1").unwrap();
        output.current_mode = Some(0);
        output.logical.as_mut().unwrap().scale = 1.75;
        assert!(select_preview(&outputs, id).is_none());
        let output = outputs.get_mut("HDMI-A-1").unwrap();
        output.logical.as_mut().unwrap().scale = 2.0;
        output.modes.remove(3);
        assert!(select_preview(&outputs, id).is_none());
    }

    #[tokio::test]
    async fn rollback_retries_transient_reads_before_and_after_the_write() {
        let preview = refresh_preview();
        let mut reads = VecDeque::from([
            Err("temporary IPC failure".into()),
            Ok(fixture_at(1)),
            Err("temporary IPC failure".into()),
            Ok(fixture_at(0)),
        ]);
        let mut writes = 0;
        let result = restore_with(
            &preview,
            || ready(reads.pop_front().unwrap()),
            || {
                writes += 1;
                ready(Ok(()))
            },
        )
        .await;
        assert!(result.is_ok());
        assert_eq!(writes, 1);
        assert!(reads.is_empty());
    }

    #[tokio::test]
    async fn rollback_never_writes_without_the_same_output_and_applicable_state() {
        let preview = refresh_preview();
        let mut failed_reads = 0;
        let result = restore_with(
            &preview,
            || {
                failed_reads += 1;
                ready(Err("temporary IPC failure".into()))
            },
            async || panic!("must not write without an observed output"),
        )
        .await;
        assert!(matches!(result, Err(RevertError::Retry(_))));
        assert_eq!(failed_reads, VERIFY_ATTEMPTS);

        let result = restore_with(
            &preview,
            || {
                let mut outputs = fixture_at(1);
                outputs.get_mut("HDMI-A-1").unwrap().identity.serial = Some("new".into());
                ready(Ok(outputs))
            },
            async || panic!("must not write to a replacement output"),
        )
        .await;
        assert!(matches!(result, Err(RevertError::Retry(_))));

        let result = restore_with(
            &preview,
            async || Ok(fixture_at(2)),
            async || panic!("must not overwrite a third mode"),
        )
        .await;
        assert!(matches!(result, Err(RevertError::NoLongerApplicable(_))));
    }

    #[tokio::test]
    async fn rollback_waits_for_the_original_monitor_across_hotplug() {
        let mut preview = refresh_preview();
        preview.uncertain = false;
        let mut replacement = fixture_at(1);
        replacement.get_mut("HDMI-A-1").unwrap().identity.serial = Some("replacement".into());
        let mut observations =
            VecDeque::from([Outputs::new(), replacement, fixture_at(1), fixture_at(0)]);
        let reads = AtomicUsize::new(0);
        let mut writes = 0;
        let result = restore_with(
            &preview,
            || {
                reads.fetch_add(1, Ordering::Relaxed);
                ready(Ok(observations.pop_front().unwrap()))
            },
            || {
                assert_eq!(reads.load(Ordering::Relaxed), 3);
                writes += 1;
                ready(Ok(()))
            },
        )
        .await;
        assert!(result.is_ok());
        assert_eq!(writes, 1);
        assert!(observations.is_empty());
    }

    #[tokio::test]
    async fn uncertain_original_state_requires_an_acknowledged_fence() {
        let mut preview = refresh_preview();
        let result = restore_with(
            &preview,
            async || Ok(fixture_at(0)),
            async || Err("IPC disconnected during restore".into()),
        )
        .await;
        assert!(matches!(result, Err(RevertError::Retry(_))));
        assert!(
            restore_with(&preview, async || Ok(fixture_at(0)), async || Ok(()))
                .await
                .is_ok()
        );
        preview.uncertain = false;
        let result = restore_with(
            &preview,
            async || Ok(fixture_at(0)),
            async || panic!("confirmed previews already on the original mode need no write"),
        )
        .await;
        assert!(result.is_ok());
    }
}
