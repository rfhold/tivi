//! Copied text, kept in memory until logout.

use std::error::Error;
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::{env, fs, io};

const MOST: usize = 50;
const LONGEST: u64 = 64 * 1024;

/// `/run/user` is in memory, and only its owner can read it.
fn file() -> io::Result<PathBuf> {
    let runtime = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| io::Error::other("XDG_RUNTIME_DIR is not set"))?;
    Ok(runtime.join("tivi/clips.json"))
}

/// Newest first.
pub(crate) fn all() -> Vec<String> {
    file()
        .and_then(fs::read)
        .ok()
        .and_then(|saved| serde_json::from_slice(&saved).ok())
        .unwrap_or_default()
}

fn save(clips: &[String]) -> io::Result<()> {
    let file = file()?;
    if let Some(folder) = file.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(folder)?;
    }
    let next = file.with_extension("new");
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&next)?
        .write_all(&serde_json::to_vec(clips)?)?;
    fs::rename(next, file)
}

/// Follows the clipboard for as long as the session lasts.
pub(crate) fn watch() -> Result<(), Box<dyn Error>> {
    let error = Command::new("wl-paste")
        .args(["--type", "text", "--watch"])
        .arg(crate::mode::program()?)
        .arg("clipboard-keep")
        .exec();
    Err(format!("could not run wl-paste: {error}").into())
}

/// Runs for each copy, with the text on standard input.
pub(crate) fn keep() -> Result<(), Box<dyn Error>> {
    // Password managers mark what they copy as sensitive.
    if env::var_os("CLIPBOARD_STATE").is_some_and(|state| state != "data") {
        return Ok(());
    }
    let mut bytes = Vec::new();
    io::stdin().take(LONGEST + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LONGEST {
        return Ok(());
    }
    if let Ok(text) = String::from_utf8(bytes) {
        save(&added(all(), text))?;
    }
    Ok(())
}

fn added(mut clips: Vec<String>, text: String) -> Vec<String> {
    if text.trim().is_empty() {
        return clips;
    }
    clips.retain(|clip| *clip != text);
    clips.insert(0, text);
    clips.truncate(MOST);
    clips
}

pub(crate) fn remove(text: &str) -> Result<(), String> {
    let mut clips = all();
    clips.retain(|clip| clip != text);
    save(&clips).map_err(|error| error.to_string())
}

pub(crate) fn copy(text: &str) -> Result<(), String> {
    let copied = || {
        let mut copy = Command::new("wl-copy")
            .args(["--type", "text/plain;charset=utf-8"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        if let Some(mut input) = copy.stdin.take() {
            input.write_all(text.as_bytes())?;
        }
        copy.wait()
    };
    match copied() {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("wl-copy: {status}")),
        Err(error) => Err(format!("could not run wl-copy: {error}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copying_again_moves_text_to_the_front() {
        let clips = vec!["b".to_owned(), "a".to_owned()];
        assert_eq!(added(clips.clone(), "a".into()), ["a", "b"]);
        assert_eq!(added(clips, " \n".into()), ["b", "a"]);
        let many = (0..MOST).map(|n| n.to_string()).collect();
        assert_eq!(added(many, "new".into()).len(), MOST);
    }
}
