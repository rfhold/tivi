mod audio;
mod bluetooth;
mod default_apps;
mod display;
mod input;
mod lock;
mod network;
pub(crate) mod niri;
mod update;

pub(crate) use display::{Preview, RevertError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Network,
    Bluetooth,
    Display,
    AudioOutput,
    Input,
    DefaultApps,
    Lock,
    Update,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Choice {
    pub(crate) id: String,
    pub(crate) label: String,
    pub(crate) current: bool,
}

impl Choice {
    pub(crate) fn new(id: impl Into<String>, label: impl Into<String>, current: bool) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            current,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub(crate) id: String,
    pub(crate) group: &'static str,
    pub(crate) label: String,
    pub(crate) value: String,
    pub(crate) enabled: bool,
    pub(crate) choices: Vec<Choice>,
}

impl Row {
    pub(crate) fn new(
        id: impl Into<String>,
        group: &'static str,
        label: impl Into<String>,
        value: impl Into<String>,
        enabled: bool,
    ) -> Self {
        Self {
            id: id.into(),
            group,
            label: label.into(),
            value: value.into(),
            enabled,
            choices: Vec::new(),
        }
    }

    pub(crate) fn with_choices(mut self, choices: Vec<Choice>) -> Self {
        self.choices = choices;
        self
    }

    pub(crate) fn permits(&self, id: &str) -> bool {
        self.enabled
            && if self.choices.is_empty() {
                self.id == id
            } else {
                self.choices
                    .iter()
                    .any(|choice| choice.id == id && !choice.current)
            }
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Outcome {
    Changed,
    Display(Preview),
    Update(String),
}

pub(crate) async fn rows(page: Page) -> Result<Vec<Row>, String> {
    match page {
        Page::Network => network::rows().await,
        Page::Bluetooth => bluetooth::rows().await,
        Page::Display => display::rows().await,
        Page::AudioOutput => audio::rows().await,
        Page::Input => blocking(input::rows).await,
        Page::DefaultApps => default_apps::rows().await,
        Page::Lock => blocking(lock::rows).await,
        Page::Update => Ok(update_rows(None)),
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())?
}

pub(crate) fn update_rows(status: Option<&str>) -> Vec<Row> {
    update::rows(status)
}

pub(crate) fn wifi_setup_kind(id: &str) -> Option<bool> {
    let (security, target) = id.strip_prefix("join:")?.split_once(':')?;
    if target.is_empty() {
        return None;
    }
    match security {
        "open" => Some(false),
        "personal" => Some(true),
        _ => None,
    }
}

pub(crate) use network::JoinError;

pub(crate) async fn join_wifi(id: &str, password: &str) -> Result<(), JoinError> {
    network::join(id, password).await
}

#[derive(Clone, Debug)]
pub(crate) struct ActionError {
    pub(crate) message: String,
    pub(crate) recovery: Option<Box<Preview>>,
}

impl From<String> for ActionError {
    fn from(message: String) -> Self {
        Self {
            message,
            recovery: None,
        }
    }
}

pub(crate) async fn act(page: Page, id: &str) -> Result<Outcome, ActionError> {
    if page == Page::Display {
        return display::preview(id)
            .await
            .map(Outcome::Display)
            .map_err(|error| ActionError {
                message: error.message,
                recovery: error.recovery,
            });
    }
    let choice = id.to_owned();
    match page {
        Page::Input => blocking(move || input::set(&choice))
            .await
            .map(|()| Outcome::Changed),
        Page::DefaultApps => default_apps::set(id).await.map(|()| Outcome::Changed),
        Page::Lock => blocking(move || lock::set(&choice))
            .await
            .map(|()| Outcome::Changed),
        Page::Network => network::act(id).await.map(|()| Outcome::Changed),
        Page::Bluetooth => bluetooth::act(id).await.map(|()| Outcome::Changed),
        Page::Display => unreachable!(),
        Page::AudioOutput => audio::select(id).await.map(|()| Outcome::Changed),
        Page::Update if id == "check" => update::check().await.map(Outcome::Update),
        Page::Update => Err("Only update checks are available.".into()),
    }
    .map_err(ActionError::from)
}

/// Makes a kept display change last, where `tivi setup` made room for it.
pub(crate) async fn keep(preview: Preview) -> Result<Outcome, ActionError> {
    display::keep(preview)
        .await
        .map(|()| Outcome::Changed)
        .map_err(ActionError::from)
}

pub(crate) async fn revert(preview: Preview) -> Result<(), RevertError> {
    display::revert(preview).await
}

#[cfg(test)]
mod tests {
    use super::{Choice, Row};

    #[test]
    fn picker_dispatches_only_enabled_noncurrent_choices() {
        let row = Row::new("scale", "Interface", "Scale", "200%", true).with_choices(vec![
            Choice::new("scale:200", "200%", true),
            Choice::new("scale:250", "250%", false),
        ]);
        assert!(!row.permits("scale"));
        assert!(!row.permits("scale:200"));
        assert!(row.permits("scale:250"));
        assert!(!row.permits("scale:300"));
        assert!(
            !Row {
                enabled: false,
                ..row
            }
            .permits("scale:250")
        );
    }
}
