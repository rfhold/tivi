use std::{collections::BTreeMap, process::Stdio, time::Duration};

use serde::Deserialize;
use tokio::{
    process::Command,
    time::{sleep, timeout},
};

use super::Row;

#[derive(Deserialize)]
struct Sink {
    name: String,
    description: String,
}

#[derive(Deserialize)]
struct Card {
    name: String,
    active_profile: String,
    profiles: BTreeMap<String, Profile>,
}

#[derive(Deserialize)]
struct Profile {
    available: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Change {
    card: String,
    before: String,
    after: String,
}

struct Output {
    sink: String,
    label: String,
    change: Option<Change>,
}

impl Output {
    fn id(&self) -> String {
        if let Some(change) = &self.change {
            serde_json::json!([self.sink, change.card, change.before, change.after]).to_string()
        } else {
            serde_json::json!([self.sink]).to_string()
        }
    }
}

fn outputs(sinks: Vec<Sink>, cards: &[Card]) -> Vec<Output> {
    let mut outputs: Vec<_> = sinks
        .into_iter()
        .map(|sink| Output {
            sink: sink.name,
            label: sink.description,
            change: None,
        })
        .collect();
    for card in cards {
        let Some(device) = card.name.strip_prefix("alsa_card.pci-") else {
            continue;
        };
        let Some((kind, input)) = card.active_profile.strip_prefix("output:").map(|p| {
            p.split_once('+')
                .map_or((p, ""), |(out, _)| (out, "+input:analog-stereo"))
        }) else {
            continue;
        };
        if card.active_profile != format!("output:{kind}{input}")
            || !outputs
                .iter()
                .any(|option| option.sink == format!("alsa_output.pci-{device}.{kind}"))
        {
            continue;
        }
        let (target, label) = match kind {
            "analog-stereo" => ("hdmi-stereo", "HDMI / DisplayPort"),
            "hdmi-stereo" => ("analog-stereo", "Analog stereo"),
            _ => continue,
        };
        let after = format!("output:{target}{input}");
        let sink = format!("alsa_output.pci-{device}.{target}");
        if card.profiles.get(&after).is_some_and(|p| p.available)
            && !outputs.iter().any(|option| option.sink == sink)
        {
            outputs.push(Output {
                sink,
                label: label.into(),
                change: Some(Change {
                    card: card.name.clone(),
                    before: card.active_profile.clone(),
                    after,
                }),
            });
        }
    }
    outputs.sort_by(|a, b| (&a.label, &a.sink).cmp(&(&b.label, &b.sink)));
    outputs
}

async fn pactl(args: &[&str]) -> Result<String, String> {
    let output = timeout(
        Duration::from_secs(2),
        Command::new("pactl")
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| "The audio service timed out.".to_owned())?
    .map_err(|e| format!("Could not run pactl: {e}"))?;
    if !output.status.success() {
        return Err(format!("Audio service rejected {}.", args[0]));
    }
    String::from_utf8(output.stdout).map_err(|_| "The audio service returned invalid text.".into())
}

async fn list<T: serde::de::DeserializeOwned>(kind: &str) -> Result<Vec<T>, String> {
    let data = pactl(&["--format=json", "list", kind]).await?;
    serde_json::from_str(&data).map_err(|e| format!("Could not read audio {kind}: {e}"))
}

async fn inspect() -> Result<(Vec<Output>, String), String> {
    let (sinks, cards, default) =
        tokio::try_join!(list("sinks"), list("cards"), pactl(&["get-default-sink"]))?;
    Ok((outputs(sinks, &cards), default.trim().to_owned()))
}

pub(super) async fn rows() -> Result<Vec<Row>, String> {
    let (options, default) = inspect().await?;
    if options.is_empty() {
        return Ok(vec![Row::new(
            "none",
            "Outputs",
            "No audio outputs",
            "",
            false,
        )]);
    }
    Ok(options
        .into_iter()
        .map(|option| {
            let current = option.sink == default;
            Row::new(
                option.id(),
                "Outputs",
                option.label,
                if current { "Current" } else { "" },
                !current,
            )
        })
        .collect())
}

async fn set_default(sink: &str) -> Result<(), String> {
    for _ in 0..8 {
        let sinks: Vec<Sink> = list("sinks").await?;
        if sinks.iter().any(|item| item.name == sink) {
            pactl(&["set-default-sink", sink]).await?;
            if pactl(&["get-default-sink"]).await?.trim() == sink {
                return Ok(());
            }
            break;
        }
        sleep(Duration::from_millis(125)).await;
    }
    Err("Could not confirm the selected audio output.".into())
}

pub(super) async fn select(id: &str) -> Result<(), String> {
    let (options, default) = inspect().await?;
    let option = options
        .into_iter()
        .find(|option| option.id() == id)
        .ok_or("That output changed or is no longer available.")?;
    if option.sink == default {
        return Ok(());
    }
    let Some(change) = option.change else {
        return set_default(&option.sink).await;
    };
    let result = async {
        pactl(&["set-card-profile", &change.card, &change.after]).await?;
        set_default(&option.sink).await
    }
    .await;
    if result.is_err() {
        let restore = async {
            let cards: Vec<Card> = list("cards").await?;
            let card = cards
                .iter()
                .find(|card| card.name == change.card)
                .ok_or("The sound card is no longer available.")?;
            if card.active_profile == change.after {
                pactl(&["set-card-profile", &change.card, &change.before]).await?;
                if !default.is_empty() {
                    set_default(&default).await?;
                }
            } else if card.active_profile != change.before {
                return Err("The sound card profile changed elsewhere.".into());
            }
            Ok::<_, String>(())
        }
        .await;
        if let Err(error) = restore {
            return Err(format!(
                "Output change failed. Could not restore the previous output: {error}"
            ));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    const CARD: &str = "alsa_card.pci-0000_00_1f.3";
    const HDMI: &str = "alsa_output.pci-0000_00_1f.3.hdmi-stereo";

    fn catalog(analog_available: bool, duplex: bool) -> Vec<Output> {
        let suffix = if duplex { "+input:analog-stereo" } else { "" };
        let active = format!("output:hdmi-stereo{suffix}");
        let target = format!("output:analog-stereo{suffix}");
        let card: Card = serde_json::from_value(serde_json::json!({
            "name": CARD, "active_profile": active,
            "profiles": { (target): {"available": analog_available} },
        }))
        .unwrap();
        outputs(
            vec![
                Sink {
                    name: HDMI.into(),
                    description: "HDMI".into(),
                },
                Sink {
                    name: "bluez_output.speaker".into(),
                    description: "Bluetooth speaker".into(),
                },
            ],
            &[card],
        )
    }

    #[test]
    fn offers_live_sinks_and_analog_profile_without_dropping_input() {
        let choices = catalog(true, true);
        assert_eq!(choices.len(), 3);
        let analog = choices
            .iter()
            .find(|choice| choice.label == "Analog stereo")
            .unwrap();
        assert_eq!(
            analog.change.as_ref().unwrap().after,
            "output:analog-stereo+input:analog-stereo"
        );
        assert!(
            choices
                .iter()
                .any(|choice| choice.sink == "bluez_output.speaker" && choice.change.is_none())
        );
        let stale = analog.id();
        assert!(
            !catalog(false, true)
                .iter()
                .any(|choice| choice.id() == stale)
        );
        assert!(
            !catalog(true, false)
                .iter()
                .any(|choice| choice.id() == stale)
        );
    }
}
