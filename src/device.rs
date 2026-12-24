use std::{process::Stdio, time::Duration};

use tokio::{process::Command, time::timeout};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(3);
const DEFAULT_SINK: &str = "@DEFAULT_AUDIO_SINK@";
const DEFAULT_SOURCE: &str = "@DEFAULT_AUDIO_SOURCE@";

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AudioState {
    pub(crate) output: String,
    pub(crate) percent: u32,
    pub(crate) muted: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AudioAction {
    Down,
    Up,
    ToggleMute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PowerAction {
    Sleep,
    Restart,
    ShutDown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PowerState {
    sleep: bool,
    restart: bool,
    shut_down: bool,
}

impl PowerState {
    pub(crate) fn allows(&self, action: PowerAction) -> bool {
        match action {
            PowerAction::Sleep => self.sleep,
            PowerAction::Restart => self.restart,
            PowerAction::ShutDown => self.shut_down,
        }
    }
}

pub(crate) async fn audio_state() -> Result<AudioState, String> {
    let (inspect, (percent, muted)) =
        tokio::try_join!(wpctl(&["inspect", DEFAULT_SINK]), read_volume())?;
    Ok(AudioState {
        output: sink_name(&inspect)?,
        percent,
        muted,
    })
}

pub(crate) async fn audio_action(action: AudioAction) -> Result<AudioState, String> {
    let args: &[&str] = match action {
        AudioAction::Down => &["set-volume", DEFAULT_SINK, "5%-"],
        AudioAction::Up => {
            // The limiter would turn an already boosted sink down.
            if read_volume().await?.0 >= 100 {
                return audio_state().await;
            }
            &["set-volume", "--limit", "1.0", DEFAULT_SINK, "5%+"]
        }
        AudioAction::ToggleMute => &["set-mute", DEFAULT_SINK, "toggle"],
    };
    wpctl(args).await?;
    audio_state().await
}

async fn wpctl(args: &[&str]) -> Result<String, String> {
    let operation = args[0];
    let output = timeout(
        REQUEST_TIMEOUT,
        Command::new("wpctl")
            .args(args)
            .env("LC_ALL", "C.UTF-8")
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .map_err(|_| format!("wpctl {operation} timed out"))?
    .map_err(|error| format!("Could not run wpctl {operation}: {error}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stderr = stderr.trim();
        return Err(if stderr.is_empty() {
            format!("wpctl {operation} failed: {}", output.status)
        } else {
            format!("wpctl {operation} failed: {stderr}")
        });
    }
    String::from_utf8(output.stdout).map_err(|_| format!("wpctl {operation} returned invalid text"))
}

pub(crate) async fn read_volume() -> Result<(u32, bool), String> {
    parse_volume(&wpctl(&["get-volume", DEFAULT_SINK]).await?)
}

/// `None` without a microphone.
pub(crate) async fn mic_muted() -> Option<bool> {
    let volume = wpctl(&["get-volume", DEFAULT_SOURCE]).await.ok()?;
    parse_volume(&volume).ok().map(|(_, muted)| muted)
}

pub(crate) async fn toggle_mic() -> Result<(), String> {
    wpctl(&["set-mute", DEFAULT_SOURCE, "toggle"])
        .await
        .map(drop)
}

pub(crate) async fn toggle_mute() -> Result<(), String> {
    wpctl(&["set-mute", DEFAULT_SINK, "toggle"]).await.map(drop)
}

pub(crate) async fn set_volume(percent: u32) -> Result<(), String> {
    let level = format!("{}%", percent.min(100));
    wpctl(&["set-volume", DEFAULT_SINK, &level]).await.map(drop)
}

/// The built-in display's backlight.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Backlight {
    name: String,
    limit: u32,
    pub(crate) percent: u32,
}

/// `None` when that display is off or missing, since changing it does nothing.
pub(crate) fn backlight() -> Option<Backlight> {
    let displays = std::fs::read_dir("/sys/class/drm").ok()?;
    displays.flatten().find(|display| {
        let name = display.file_name();
        let name = name.to_string_lossy();
        (name.contains("-eDP-") || name.contains("-LVDS-"))
            && std::fs::read_to_string(display.path().join("enabled"))
                .is_ok_and(|state| state.trim() == "enabled")
    })?;
    let folder = std::fs::read_dir("/sys/class/backlight").ok()?;
    let path = folder.flatten().map(|entry| entry.path()).min()?;
    let number = |file: &str| -> Option<u32> {
        let text = std::fs::read_to_string(path.join(file)).ok()?;
        text.trim().parse().ok()
    };
    let limit = number("max_brightness").filter(|limit| *limit > 0)?;
    Some(Backlight {
        name: path.file_name()?.to_str()?.to_owned(),
        limit,
        percent: (f64::from(number("brightness")?) * 100.0 / f64::from(limit)).round() as u32,
    })
}

/// Never all the way down, so the screen stays readable.
pub(crate) async fn set_backlight(backlight: Backlight, percent: u32) -> Result<(), String> {
    let level = u64::from(backlight.limit) * u64::from(percent.clamp(1, 100)) / 100;
    let set = async {
        zbus::Connection::system()
            .await?
            .call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1/session/auto",
                Some("org.freedesktop.login1.Session"),
                "SetBrightness",
                &("backlight", backlight.name.as_str(), level.max(1) as u32),
            )
            .await
    };
    match timeout(REQUEST_TIMEOUT, set).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("setting the brightness timed out".into()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Battery {
    pub(crate) percent: u32,
    pub(crate) charging: bool,
    /// Running on it, with no charger in.
    pub(crate) draining: bool,
}

pub(crate) fn battery() -> Option<Battery> {
    let supplies = std::fs::read_dir("/sys/class/power_supply").ok()?;
    supplies.flatten().find_map(|supply| {
        let read = |file: &str| {
            std::fs::read_to_string(supply.path().join(file))
                .ok()
                .map(|text| text.trim().to_owned())
        };
        // A mouse or keyboard says "Device" here.
        let own = read("type")? == "Battery" && read("scope").is_none_or(|scope| scope != "Device");
        let status = read("status")?;
        own.then_some(Battery {
            percent: read("capacity")?.parse().ok()?,
            charging: status == "Charging",
            draining: status == "Discharging",
        })
    })
}

pub(crate) fn caps_lock() -> bool {
    std::fs::read_dir("/sys/class/leds").is_ok_and(|lights| {
        lights.flatten().any(|light| {
            light.file_name().to_string_lossy().ends_with("::capslock")
                && std::fs::read_to_string(light.path().join("brightness"))
                    .is_ok_and(|on| on.trim() != "0")
        })
    })
}

fn parse_volume(output: &str) -> Result<(u32, bool), String> {
    let invalid = || "wpctl returned an invalid volume or mute state".to_owned();
    let mut fields = output.split_whitespace();
    if fields.next() != Some("Volume:") {
        return Err(invalid());
    }
    let scale = fields
        .next()
        .and_then(|field| field.parse::<f64>().ok())
        .ok_or_else(invalid)?;
    let percent = (scale * 100.0).round();
    if scale < 0.0 || !(0.0..=f64::from(u32::MAX)).contains(&percent) {
        return Err(invalid());
    }
    let muted = match (fields.next(), fields.next()) {
        (None, None) => false,
        (Some("[MUTED]"), None) => true,
        _ => return Err(invalid()),
    };
    Ok((percent as u32, muted))
}

fn sink_name(inspect: &str) -> Result<String, String> {
    let properties = inspect.lines().filter_map(|line| {
        let line = line.trim_start().trim_start_matches("* ");
        let (key, value) = line.split_once(" = ")?;
        let value = value.strip_prefix('"')?.strip_suffix('"')?.trim();
        (!value.is_empty()).then_some((key, value))
    });
    ["node.description", "node.nick", "node.name"]
        .into_iter()
        .find_map(|key| {
            properties
                .clone()
                .find_map(|(property, value)| (property == key).then_some(value))
        })
        .map(str::to_owned)
        .ok_or_else(|| "wpctl did not report a name for the default audio output".to_owned())
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait LoginManager {
    fn can_suspend(&self) -> zbus::Result<String>;
    fn can_reboot(&self) -> zbus::Result<String>;
    fn can_power_off(&self) -> zbus::Result<String>;

    fn suspend(&self, interactive: bool) -> zbus::Result<()>;
    fn reboot(&self, interactive: bool) -> zbus::Result<()>;
    fn power_off(&self, interactive: bool) -> zbus::Result<()>;
}

pub(crate) async fn power_state() -> Result<PowerState, String> {
    timeout(REQUEST_TIMEOUT, async {
        let manager = login_manager().await?;
        let (sleep, restart, shut_down) = tokio::try_join!(
            power_allowed(&manager, PowerAction::Sleep),
            power_allowed(&manager, PowerAction::Restart),
            power_allowed(&manager, PowerAction::ShutDown),
        )?;
        Ok(PowerState {
            sleep,
            restart,
            shut_down,
        })
    })
    .await
    .map_err(|_| "Checking power availability timed out".to_owned())?
}

pub(crate) async fn power_action(action: PowerAction) -> Result<(), String> {
    let label = power_label(action);
    timeout(REQUEST_TIMEOUT, async {
        let manager = login_manager().await?;
        if !power_allowed(&manager, action).await? {
            return Err(format!("{label} is not available"));
        }

        match action {
            PowerAction::Sleep => manager.suspend(false).await,
            PowerAction::Restart => manager.reboot(false).await,
            PowerAction::ShutDown => manager.power_off(false).await,
        }
        .map_err(|error| format!("{label} failed: {error}"))
    })
    .await
    .map_err(|_| format!("{label} timed out; the request may have reached logind"))?
}

async fn login_manager() -> Result<LoginManagerProxy<'static>, String> {
    let connection = zbus::Connection::system()
        .await
        .map_err(|error| format!("Could not connect to the system bus: {error}"))?;
    LoginManagerProxy::builder(&connection)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
        .map_err(|error| format!("Could not connect to logind: {error}"))
}

async fn power_allowed(
    manager: &LoginManagerProxy<'_>,
    action: PowerAction,
) -> Result<bool, String> {
    let capability = match action {
        PowerAction::Sleep => manager.can_suspend().await,
        PowerAction::Restart => manager.can_reboot().await,
        PowerAction::ShutDown => manager.can_power_off().await,
    }
    .map_err(|error| format!("Could not check {}: {error}", power_label(action)))?;
    Ok(capability_allows(&capability))
}

fn capability_allows(capability: &str) -> bool {
    capability == "yes"
}

fn power_label(action: PowerAction) -> &'static str {
    match action {
        PowerAction::Sleep => "Sleep",
        PowerAction::Restart => "Restart",
        PowerAction::ShutDown => "Shut Down",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wpctl_volume_and_mute() {
        assert_eq!(parse_volume("Volume: 0.40\n"), Ok((40, false)));
        assert_eq!(parse_volume("Volume: 0.57 [MUTED]\n"), Ok((57, true)));
        assert_eq!(parse_volume("Volume: 1.25\n"), Ok((125, false)));
    }

    #[test]
    fn rejects_invalid_wpctl_volume_output() {
        for output in [
            "",
            "volume: 0.40",
            "Volume: NaN",
            "Volume: inf",
            "Volume: -0.01",
            "Volume: 1000000000",
            "Volume: 0.40 [UNKNOWN]",
            "Volume: 0.40 [MUTED] extra",
        ] {
            assert!(parse_volume(output).is_err(), "{output:?}");
        }
    }

    #[test]
    fn chooses_the_best_default_sink_name() {
        let inspect = r#"
    node.name = "alsa_output.pci-stereo"
  * node.nick = "HDMI"
  * node.description = "Built-in Audio Digital Stereo (HDMI)"
"#;
        assert_eq!(
            sink_name(inspect).as_deref(),
            Ok("Built-in Audio Digital Stereo (HDMI)")
        );
        assert_eq!(
            sink_name("  * node.description = \"\"\n  * node.nick = \"HDMI\"\n").as_deref(),
            Ok("HDMI")
        );
        assert_eq!(
            sink_name("  * node.name = \"alsa_output.pci-stereo\"\n").as_deref(),
            Ok("alsa_output.pci-stereo")
        );
        assert!(sink_name("id 72, type PipeWire:Interface:Node\n").is_err());
    }

    #[test]
    fn only_yes_means_noninteractive_power_is_available() {
        assert!(capability_allows("yes"));
        for capability in ["no", "challenge", "na", "unknown", "", "YES", " yes"] {
            assert!(!capability_allows(capability));
        }
    }

    #[test]
    fn power_availability_defaults_to_disabled_and_is_per_action() {
        for action in [
            PowerAction::Sleep,
            PowerAction::Restart,
            PowerAction::ShutDown,
        ] {
            assert!(!PowerState::default().allows(action));
            let state = PowerState {
                sleep: action == PowerAction::Sleep,
                restart: action == PowerAction::Restart,
                shut_down: action == PowerAction::ShutDown,
            };
            for checked in [
                PowerAction::Sleep,
                PowerAction::Restart,
                PowerAction::ShutDown,
            ] {
                assert_eq!(state.allows(checked), action == checked);
            }
        }
    }
}
