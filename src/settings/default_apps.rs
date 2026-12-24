//! Which app opens each kind of file or link.

use std::collections::HashMap;
use std::process::Stdio;
use std::time::Duration;

use tokio::{process::Command, time::timeout};

use super::{Choice, Row};
use crate::apps;

/// The first type decides what the row shows.
const KINDS: [(&str, &str, &[&str]); 8] = [
    (
        "Internet",
        "Web browser",
        &[
            "x-scheme-handler/https",
            "x-scheme-handler/http",
            "text/html",
            "application/xhtml+xml",
        ],
    ),
    (
        "Internet",
        "Email",
        &["x-scheme-handler/mailto", "message/rfc822"],
    ),
    ("Files", "Folders", &["inode/directory"]),
    (
        "Files",
        "Text",
        &[
            "text/plain",
            "text/markdown",
            "application/json",
            "application/toml",
            "application/x-shellscript",
        ],
    ),
    ("Files", "PDF", &["application/pdf"]),
    (
        "Files",
        "Images",
        &[
            "image/png",
            "image/jpeg",
            "image/gif",
            "image/webp",
            "image/bmp",
            "image/svg+xml",
            "image/avif",
        ],
    ),
    (
        "Files",
        "Music",
        &[
            "audio/mpeg",
            "audio/flac",
            "audio/ogg",
            "audio/x-wav",
            "audio/mp4",
            "audio/x-opus+ogg",
        ],
    ),
    (
        "Files",
        "Video",
        &[
            "video/mp4",
            "video/x-matroska",
            "video/webm",
            "video/quicktime",
            "video/x-msvideo",
        ],
    ),
];

#[derive(Debug, Default, PartialEq, Eq)]
struct Handlers {
    current: Option<String>,
    registered: Vec<String>,
}

pub(super) async fn rows() -> Result<Vec<Row>, String> {
    let names: HashMap<_, _> = apps::installed()
        .await
        .into_iter()
        .map(|app| (app.id, app.name))
        .collect();
    let mut rows = Vec::new();
    for (group, label, types) in KINDS {
        rows.push(row(group, label, &handlers(types[0]).await?, &names));
    }
    Ok(rows)
}

fn row(group: &'static str, label: &str, found: &Handlers, names: &HashMap<String, String>) -> Row {
    let name = |id: &str| names.get(id.trim_end_matches(".desktop")).cloned();
    let mut choices: Vec<_> = found
        .registered
        .iter()
        .filter_map(|app| {
            let current = found.current.as_ref() == Some(app);
            // Apps that hide themselves are not for opening files by hand.
            let name = name(app).or_else(|| current.then(|| plain(app)))?;
            Some(Choice::new(format!("{label}={app}"), name, current))
        })
        .collect();
    choices.sort_by_key(|choice| choice.label.to_lowercase());
    let value = match &found.current {
        Some(app) => name(app).unwrap_or_else(|| plain(app)),
        None if choices.is_empty() => "No app installed".into(),
        None => "Not chosen".into(),
    };
    let enabled = choices.iter().any(|choice| !choice.current);
    Row::new(label, group, label, value, enabled).with_choices(choices)
}

/// A readable name from an id like `org.example.Viewer.desktop`.
fn plain(app: &str) -> String {
    let id = app.trim_end_matches(".desktop");
    id.rsplit('.').next().unwrap_or(id).to_owned()
}

pub(super) async fn set(id: &str) -> Result<(), String> {
    let gone = "This app is no longer available.";
    let (label, app) = id.split_once('=').ok_or(gone)?;
    let (.., types) = KINDS
        .iter()
        .find(|(_, name, _)| *name == label)
        .ok_or(gone)?;
    let mut opens = Vec::new();
    for kind in *types {
        if handlers(kind)
            .await?
            .registered
            .iter()
            .any(|other| other == app)
        {
            opens.push(*kind);
        }
    }
    if opens.is_empty() {
        return Err(gone.into());
    }
    run("xdg-mime", &[&["default", app], &opens[..]].concat())
        .await
        .map(drop)?;
    if handlers(types[0]).await?.current.as_deref() != Some(app) {
        return Err("The system kept its old choice.".into());
    }
    Ok(())
}

async fn handlers(kind: &str) -> Result<Handlers, String> {
    Ok(parse(&run("gio", &["mime", kind]).await?))
}

/// `gio mime` indents app ids with a tab, under a heading for each list.
fn parse(output: &str) -> Handlers {
    let mut found = Handlers::default();
    let mut registered = false;
    for line in output.lines() {
        if let Some(app) = line.strip_prefix('\t') {
            if registered {
                found.registered.push(app.trim().into());
            }
        } else {
            registered = line.starts_with("Registered");
            if line.starts_with("Default application") {
                found.current = line.rsplit(": ").next().map(|app| app.trim().to_owned());
            }
        }
    }
    found
}

async fn run(program: &str, arguments: &[&str]) -> Result<String, String> {
    let output = timeout(
        Duration::from_secs(5),
        Command::new(program)
            .args(arguments)
            .env("LC_ALL", "C.UTF-8")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| format!("{program} timed out."))?
    .map_err(|error| format!("Could not run {program}: {error}"))?;
    if !output.status.success() {
        eprintln!(
            "tivi: {program}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        return Err(format!("{program} failed."));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hidden_apps_show_only_while_in_use() {
        let found = parse(
            "Default application for “image/png”: org.example.Annotator.desktop\nRegistered applications:\n\torg.example.Annotator.desktop\n\tfirefox.desktop\n\thidden.desktop\nRecommended applications:\n\tfirefox.desktop\n",
        );
        assert_eq!(found.registered.len(), 3);
        let names = HashMap::from([("firefox".to_owned(), "Firefox".to_owned())]);
        let row = row("Files", "Images", &found, &names);
        assert_eq!(row.value, "Annotator");
        let labels: Vec<_> = row.choices.iter().map(|choice| &*choice.label).collect();
        assert_eq!(labels, ["Annotator", "Firefox"]);
        assert!(row.permits("Images=firefox.desktop"));
    }

    #[test]
    fn a_type_without_apps_has_no_choices() {
        let found = parse("No default applications for “video/mp4”\nNo registered applications\n");
        assert_eq!(found, Handlers::default());
        let row = row("Files", "Video", &found, &HashMap::new());
        assert!(!row.enabled);
        assert_eq!(row.value, "No app installed");
    }
}
