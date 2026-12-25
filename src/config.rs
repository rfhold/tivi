//! What this Tivi does. A mode is only a set of defaults; nothing outside this
//! file may ask which mode is on, only what a flag says. Switching modes is the
//! one exception.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde::Deserialize;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Mode {
    #[default]
    Htpc,
    Pc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Flags {
    /// Home covers the screen instead of opening as a window.
    pub(crate) fullscreen_home: bool,
    /// Home goes away after opening an app, or on Escape.
    pub(crate) summoned: bool,
    /// Home lists every installed app, not only those registered with Tivi.
    pub(crate) all_apps: bool,
    /// Home is the desktop, behind every window.
    pub(crate) desktop: bool,
    /// Tivi draws the bar and its panels.
    pub(crate) bar: bool,
    /// The overlay shows app notifications.
    pub(crate) notifications: bool,
    /// The overlay shows volume changes.
    pub(crate) volume_display: bool,
    /// The screen locks when idle and before sleep.
    pub(crate) idle_lock: bool,
    /// Tivi asks for the password when an app wants administrator rights.
    pub(crate) admin_prompts: bool,
    /// Copied text can be found again until logout.
    pub(crate) clipboard_history: bool,
    /// Settings has the pages a desktop needs, such as input and default apps.
    pub(crate) desktop_settings: bool,
}

/// Minutes without input; 0 is never.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Idle {
    pub(crate) lock_after: u32,
    /// Only on battery.
    pub(crate) sleep_after: u32,
}

impl Default for Idle {
    fn default() -> Self {
        Self {
            lock_after: 10,
            sleep_after: 20,
        }
    }
}

impl Mode {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Self::Htpc => "htpc",
            Self::Pc => "pc",
        }
    }

    pub(crate) fn other(self) -> Self {
        match self {
            Self::Htpc => Self::Pc,
            Self::Pc => Self::Htpc,
        }
    }

    pub(crate) fn icon(self) -> &'static [u8] {
        match self {
            Self::Htpc => include_bytes!("icons/tv.svg"),
            Self::Pc => include_bytes!("icons/display.svg"),
        }
    }

    /// For a control that changes to this mode.
    pub(crate) fn switch_label(self) -> &'static str {
        match self {
            Self::Htpc => "Switch to HTPC Mode",
            Self::Pc => "Switch to PC Mode",
        }
    }

    fn flags(self) -> Flags {
        match self {
            Self::Htpc => Flags {
                fullscreen_home: true,
                summoned: false,
                all_apps: false,
                desktop: false,
                bar: false,
                notifications: true,
                volume_display: true,
                idle_lock: false,
                admin_prompts: false,
                clipboard_history: false,
                desktop_settings: false,
            },
            Self::Pc => Flags {
                fullscreen_home: false,
                summoned: true,
                all_apps: true,
                desktop: true,
                bar: true,
                notifications: true,
                volume_display: true,
                idle_lock: true,
                admin_prompts: true,
                clipboard_history: true,
                desktop_settings: true,
            },
        }
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    flags: Overrides,
    #[serde(default)]
    idle: Idle,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Overrides {
    fullscreen_home: Option<bool>,
    summoned: Option<bool>,
    all_apps: Option<bool>,
    desktop: Option<bool>,
    bar: Option<bool>,
    notifications: Option<bool>,
    volume_display: Option<bool>,
    idle_lock: Option<bool>,
    admin_prompts: Option<bool>,
    clipboard_history: Option<bool>,
    desktop_settings: Option<bool>,
}

fn parse(contents: &str) -> Result<(Flags, Idle), toml::de::Error> {
    let File { mode, flags, idle } = toml::from_str(contents)?;
    let preset = mode.flags();
    let flags = Flags {
        fullscreen_home: flags.fullscreen_home.unwrap_or(preset.fullscreen_home),
        summoned: flags.summoned.unwrap_or(preset.summoned),
        all_apps: flags.all_apps.unwrap_or(preset.all_apps),
        desktop: flags.desktop.unwrap_or(preset.desktop),
        bar: flags.bar.unwrap_or(preset.bar),
        notifications: flags.notifications.unwrap_or(preset.notifications),
        volume_display: flags.volume_display.unwrap_or(preset.volume_display),
        idle_lock: flags.idle_lock.unwrap_or(preset.idle_lock),
        admin_prompts: flags.admin_prompts.unwrap_or(preset.admin_prompts),
        clipboard_history: flags.clipboard_history.unwrap_or(preset.clipboard_history),
        desktop_settings: flags.desktop_settings.unwrap_or(preset.desktop_settings),
    };
    Ok((flags, idle))
}

/// Read once; changes apply when Tivi restarts.
pub(crate) fn flags() -> Flags {
    settings().0
}

pub(crate) fn idle() -> Idle {
    settings().1
}

/// As the file has it now, for switching.
pub(crate) fn saved_mode(config_home: &Path) -> Result<Mode, String> {
    let path = file(config_home);
    match std::fs::read_to_string(&path) {
        Ok(contents) => toml::from_str::<File>(&contents)
            .map(|file| file.mode)
            .map_err(|error| format!("Could not read Tivi’s settings: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Mode::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// As the file has it now, for the page that changes it.
pub(crate) fn saved_idle() -> Result<Idle, String> {
    let path = file(&config_home().ok_or("HOME is not set")?);
    match std::fs::read_to_string(&path) {
        Ok(contents) => parse(&contents)
            .map(|(_, idle)| idle)
            .map_err(|error| format!("Could not read Tivi’s settings: {error}")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Idle::default()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

fn settings() -> (Flags, Idle) {
    let preset = (Mode::default().flags(), Idle::default());
    if cfg!(test) {
        return preset;
    }
    static SETTINGS: OnceLock<(Flags, Idle)> = OnceLock::new();
    *SETTINGS.get_or_init(|| {
        let Some(path) = config_home().map(|home| file(&home)) else {
            return preset;
        };
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("tivi: could not read {}: {error}", path.display());
                }
                return preset;
            }
        };
        parse(&contents).unwrap_or_else(|error| {
            eprintln!("tivi: ignoring {}: {error}", path.display());
            preset
        })
    })
}

pub(crate) fn file(config_home: &Path) -> PathBuf {
    config_home.join("tivi/config.toml")
}

pub(crate) fn config_home() -> Option<PathBuf> {
    let absolute = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
    };
    absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|home| home.join(".config")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_settings_keep_the_tv_as_it_was() {
        assert_eq!(parse("").unwrap().0, Mode::Htpc.flags());
        assert!(Mode::Htpc.flags().fullscreen_home);
        assert!(!Mode::Htpc.flags().all_apps);
    }

    #[test]
    fn a_flag_overrides_only_itself() {
        let (flags, idle) =
            parse("mode = \"pc\"\n[flags]\nnotifications = false\n[idle]\nsleep_after = 0")
                .unwrap();
        assert_eq!((idle.lock_after, idle.sleep_after), (10, 0));
        assert_eq!(
            flags,
            Flags {
                notifications: false,
                ..Mode::Pc.flags()
            }
        );
    }

    #[test]
    fn mistakes_are_reported() {
        assert!(parse("mode = \"tv\"").is_err());
        assert!(parse("[flags]\nnotification = true").is_err());
    }
}
