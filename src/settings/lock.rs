//! When the screen locks and the computer sleeps, saved in Tivi's own file.

use std::fs;
use std::io::ErrorKind;
use std::process::Command;

use toml_edit::{DocumentMut, Item, Table, value};

use super::{Choice, Row};
use crate::config;

const MINUTES: [u32; 8] = [0, 1, 5, 10, 15, 20, 30, 60];

pub(super) fn rows() -> Result<Vec<Row>, String> {
    let idle = config::saved_idle()?;
    Ok(vec![
        row(
            "lock_after",
            "Lock when idle",
            "Lock after",
            idle.lock_after,
        ),
        row("sleep_after", "On battery", "Sleep after", idle.sleep_after),
    ])
}

fn row(id: &str, group: &'static str, label: &str, current: u32) -> Row {
    let mut offered = MINUTES.to_vec();
    if let Err(index) = offered.binary_search(&current) {
        offered.insert(index, current);
    }
    let choices = offered
        .into_iter()
        .map(|minutes| Choice::new(format!("{id}={minutes}"), name(minutes), minutes == current))
        .collect();
    Row::new(id, group, label, name(current), true).with_choices(choices)
}

fn name(minutes: u32) -> String {
    match minutes {
        0 => "Never".into(),
        1 => "1 minute".into(),
        60 => "1 hour".into(),
        _ => format!("{minutes} minutes"),
    }
}

pub(super) fn set(id: &str) -> Result<(), String> {
    let gone = "This setting is no longer available.";
    let row = rows()?
        .into_iter()
        .find(|row| row.permits(id))
        .ok_or(gone)?;
    let minutes = id
        .rsplit('=')
        .next()
        .and_then(|minutes| minutes.parse().ok());
    let path = config::config_home()
        .map(|home| config::file(&home))
        .ok_or("HOME is not set")?;
    let failed = |error: std::io::Error| format!("{}: {error}", path.display());
    let before = match fs::read_to_string(&path) {
        Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
        read => read.map_err(failed)?,
    };
    let after = edited(&before, &row.id, minutes.ok_or(gone)?)?;
    // Dotfiles are often links, so follow them instead of replacing them.
    let real = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    let staged = real.with_extension("toml.tivi-new");
    fs::write(&staged, after)
        .and_then(|()| fs::rename(&staged, &real))
        .map_err(failed)?;
    // It reads its settings once.
    let restarted = Command::new("systemctl")
        .args(["--user", "try-restart", "tivi-idle.service"])
        .status();
    match restarted {
        Ok(status) if status.success() => Ok(()),
        _ => Err("Saved, but it only applies after you log in again.".into()),
    }
}

fn edited(contents: &str, name: &str, minutes: u32) -> Result<String, String> {
    let mut document: DocumentMut = contents
        .parse()
        .map_err(|error| format!("Could not read Tivi’s settings: {error}"))?;
    let idle = document
        .entry("idle")
        .or_insert_with(|| Item::Table(Table::new()));
    idle.as_table_like_mut()
        .ok_or("Tivi’s settings have an “idle” that is not a section.")?
        .insert(name, value(i64::from(minutes)));
    Ok(document.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saving_keeps_everything_else() {
        let old = "mode = \"pc\" # mine\n\n[flags]\nbar = false\n";
        let new = edited(old, "lock_after", 5).unwrap();
        assert!(new.starts_with(old), "{new}");
        let again = edited(&new, "lock_after", 0).unwrap();
        assert!(again.contains("[idle]\nlock_after = 0"), "{again}");
        assert_eq!(again.matches("lock_after").count(), 1);
    }

    #[test]
    fn a_time_set_by_hand_is_offered_in_order() {
        let row = row("lock_after", "", "", 7);
        assert_eq!(row.value, "7 minutes");
        assert_eq!(row.choices[3].label, "7 minutes");
        assert!(!row.permits("lock_after=7") && row.permits("lock_after=0"));
    }
}
