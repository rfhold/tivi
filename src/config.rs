//! What this Tivi does. A mode is only a set of defaults; nothing outside this
//! file may ask which mode is on, only what a flag says.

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
}

impl Mode {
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
            },
            Self::Pc => Flags {
                fullscreen_home: false,
                summoned: true,
                all_apps: true,
                desktop: true,
                bar: true,
                notifications: true,
                volume_display: true,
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
}

fn parse(contents: &str) -> Result<Flags, toml::de::Error> {
    let File { mode, flags } = toml::from_str(contents)?;
    let preset = mode.flags();
    Ok(Flags {
        fullscreen_home: flags.fullscreen_home.unwrap_or(preset.fullscreen_home),
        summoned: flags.summoned.unwrap_or(preset.summoned),
        all_apps: flags.all_apps.unwrap_or(preset.all_apps),
        desktop: flags.desktop.unwrap_or(preset.desktop),
        bar: flags.bar.unwrap_or(preset.bar),
        notifications: flags.notifications.unwrap_or(preset.notifications),
        volume_display: flags.volume_display.unwrap_or(preset.volume_display),
    })
}

/// Read once; changes apply when Tivi restarts.
pub(crate) fn flags() -> Flags {
    if cfg!(test) {
        return Mode::default().flags();
    }
    static FLAGS: OnceLock<Flags> = OnceLock::new();
    *FLAGS.get_or_init(|| {
        let Some(path) = config_home().map(|home| file(&home)) else {
            return Mode::default().flags();
        };
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    eprintln!("tivi: could not read {}: {error}", path.display());
                }
                return Mode::default().flags();
            }
        };
        parse(&contents).unwrap_or_else(|error| {
            eprintln!("tivi: ignoring {}: {error}", path.display());
            Mode::default().flags()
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
        assert_eq!(parse("").unwrap(), Mode::Htpc.flags());
        assert!(Mode::Htpc.flags().fullscreen_home);
        assert!(!Mode::Htpc.flags().all_apps);
    }

    #[test]
    fn a_flag_overrides_only_itself() {
        let flags = parse("mode = \"pc\"\n[flags]\nnotifications = false").unwrap();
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
