//! `tivi mode`: changes between HTPC and PC mode without logging out.

use std::error::Error;
use std::fs::{self, File, TryLockError};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use crate::config::{self, Mode};
use crate::{apps, curtain, setup};

/// Each reads the flags as it starts, and stops if it is not wanted.
const SERVICES: [&str; 6] = [
    "tivi-desktop.service",
    "tivi-overlay.service",
    "tivi-bar.service",
    "tivi-idle.service",
    "tivi-admin.service",
    "tivi-clipboard.service",
];
const USAGE: &str = "usage: tivi mode [htpc | pc | toggle]";

/// The mode a switch would lead to, or `None` if `tivi setup` did not set up
/// this session.
pub(crate) fn other() -> Option<Mode> {
    let home = config::config_home().filter(|home| setup::done(home))?;
    Some(config::saved_mode(&home).ok()?.other())
}

pub(crate) async fn switch() -> Result<(), String> {
    // This stops the caller, so Niri has to run it.
    apps::spawn_tivi(&["mode", "toggle"]).await
}

pub(crate) fn run(arguments: &[String]) -> Result<(), Box<dyn Error>> {
    let home = config::config_home().ok_or("HOME is not set")?;
    let words: Vec<_> = arguments.iter().map(String::as_str).collect();
    if words.is_empty() {
        println!("{}", config::saved_mode(&home)?.word());
        return Ok(());
    }
    if !setup::done(&home) {
        return Err("run `tivi setup htpc` or `tivi setup pc` first".into());
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    let lock = File::create(Path::new(&runtime).join("tivi-mode.lock"))?;
    match lock.try_lock() {
        Err(TryLockError::WouldBlock) => return Err("a switch is already under way".into()),
        other => other?,
    }
    let current = config::saved_mode(&home)?;
    let wanted = match words[..] {
        ["htpc"] => Mode::Htpc,
        ["pc"] => Mode::Pc,
        ["toggle"] => current.other(),
        _ => return Err(USAGE.into()),
    };
    if wanted == current {
        println!("Already in {} mode.", wanted.word());
        return Ok(());
    }
    // The lock lasts until the program ends, so a second press does nothing.
    curtain::over(wanted.icon(), move || {
        change(&home, wanted).map_err(|error| error.to_string())
    })
}

fn change(home: &Path, wanted: Mode) -> Result<(), Box<dyn Error>> {
    setup::write_mode(home, wanted)?;
    let restarted = Command::new("systemctl")
        .args(["--user", "restart"])
        .args(SERVICES)
        .status()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(show_home())?;
    if !restarted.success() {
        return Err("some of Tivi did not restart; log out and in".into());
    }
    Ok(())
}

/// Closes Home and any page from the old mode, then opens Home if the new one
/// has it as a window.
async fn show_home() -> Result<(), String> {
    // A display change being tried out is put back before its page closes.
    for _ in 0..50 {
        if !apps::close_tivi().await? {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    // Read here for the first time, so these are the new mode's.
    let flags = config::flags();
    if !flags.summoned {
        apps::spawn_tivi(&[]).await?;
    }
    // Showing it before it is there would spoil the change.
    for _ in 0..60 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        let layers = apps::layers().await?;
        let there = |wanted: bool, name: &str| !wanted || layers.contains(name);
        if there(flags.desktop, "\"tivi-desktop\"")
            && there(flags.bar, "\"tivi-bar\"")
            && (flags.summoned || apps::tivi_open().await?)
        {
            // Its first frame, with the apps in it, follows shortly.
            tokio::time::sleep(Duration::from_millis(400)).await;
            break;
        }
    }
    Ok(())
}

/// This program's path, also after an update has replaced its file. Linux then
/// adds a note to the path, and nothing by that name can be started.
pub(crate) fn program() -> std::io::Result<std::path::PathBuf> {
    let path = fs::read_link("/proc/self/exe")?;
    Ok(
        match path
            .to_str()
            .and_then(|path| path.strip_suffix(" (deleted)"))
        {
            Some(replaced) => replaced.into(),
            None => path,
        },
    )
}
