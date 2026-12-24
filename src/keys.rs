//! What the volume, brightness and media keys run.

use std::error::Error;

use crate::{device, status};

const STEP: u32 = 5;

pub(crate) fn run(words: &[&str]) -> Option<Result<(), Box<dyn Error>>> {
    let press = Press::parse(words)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build();
    Some(match runtime {
        Ok(runtime) => runtime.block_on(press.act()).map_err(Into::into),
        Err(error) => Err(error.into()),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Press {
    Volume(bool),
    Mute,
    Microphone,
    Brightness(bool),
    Media(&'static str),
}

impl Press {
    fn parse(words: &[&str]) -> Option<Self> {
        Some(match words {
            ["volume", "up"] => Self::Volume(true),
            ["volume", "down"] => Self::Volume(false),
            ["volume", "mute"] => Self::Mute,
            ["mic", "mute"] => Self::Microphone,
            ["brightness", "up"] => Self::Brightness(true),
            ["brightness", "down"] => Self::Brightness(false),
            ["media", "play"] => Self::Media("PlayPause"),
            ["media", "next"] => Self::Media("Next"),
            ["media", "previous"] => Self::Media("Previous"),
            ["media", "stop"] => Self::Media("Stop"),
            _ => return None,
        })
    }

    async fn act(self) -> Result<(), String> {
        match self {
            // The overlay follows the volume by itself.
            Self::Volume(up) => {
                let (percent, muted) = device::read_volume().await?;
                if up && muted {
                    device::toggle_mute().await?;
                }
                // Something else may have boosted it past the limit.
                if up && percent >= 100 {
                    return Ok(());
                }
                device::set_volume(step(percent, up)).await
            }
            Self::Mute => device::toggle_mute().await,
            Self::Microphone => {
                device::toggle_mic().await?;
                match device::mic_muted().await {
                    Some(true) => status::show_level(0, "Microphone off").await,
                    Some(false) => status::show_level(100, "Microphone on").await,
                    None => Ok(()),
                }
            }
            Self::Brightness(up) => {
                let Some(light) = device::backlight() else {
                    return Ok(());
                };
                let percent = step(light.percent, up).max(1);
                device::set_backlight(light, percent).await?;
                status::show_level(percent, &format!("Brightness {percent}%")).await
            }
            Self::Media(method) => status::control_media(method).await,
        }
    }
}

/// The next multiple of the step, so levels stay round.
fn step(percent: u32, up: bool) -> u32 {
    if up {
        (percent / STEP + 1) * STEP
    } else {
        percent.div_ceil(STEP).saturating_sub(1) * STEP
    }
    .min(100)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_land_on_round_levels() {
        assert_eq!(
            [0, 1, 42, 45, 98, 100].map(|at| step(at, true)),
            [5, 5, 45, 50, 100, 100]
        );
        assert_eq!(
            [0, 1, 42, 45, 98, 140].map(|at| step(at, false)),
            [0, 0, 40, 40, 95, 100]
        );
    }

    #[test]
    fn only_whole_commands_are_keys() {
        assert_eq!(Press::parse(&["media", "next"]), Some(Press::Media("Next")));
        assert_eq!(Press::parse(&["volume"]), None);
        assert_eq!(Press::parse(&["mic", "up"]), None);
    }
}
