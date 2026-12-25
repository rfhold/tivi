//! `tivi setup`: per-user files, shown before they are written.

use std::error::Error;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::{fs, io, process};

use crate::config::{self, Mode};
use crate::settings::niri::{DISPLAYS, HEADER, INPUT};

const INCLUDE: &str = "include \"./tivi.kdl\"";
/// First, since Niri uses the first entry for a display.
const DISPLAYS_INCLUDE: &str = "include \"./tivi-displays.kdl\"";
const HTPC: &str = include_str!("../config/niri-htpc.kdl");
const PC: &str = include_str!("../config/niri-pc.kdl");
/// Noctalia does the same jobs, and only one shell can do them at a time.
const NOCTALIA: &str = "spawn-at-startup \"noctalia\"";
const NOCTALIA_OFF: &str = "// Off while Tivi runs the desktop: spawn-at-startup \"noctalia\"";
const USAGE: &str = "usage: tivi setup htpc|pc [--yes]\n       tivi setup --undo [--yes]";

/// A file's new contents, or `None` to remove it.
struct Change {
    path: PathBuf,
    contents: Option<String>,
}

pub(crate) fn run(arguments: &[String]) -> Result<(), Box<dyn Error>> {
    let mut words: Vec<_> = arguments.iter().map(String::as_str).collect();
    let yes = words.contains(&"--yes");
    words.retain(|word| *word != "--yes");
    let mode = match words[..] {
        ["htpc"] => Some(Mode::Htpc),
        ["pc"] => Some(Mode::Pc),
        ["--undo"] => None,
        _ => return Err(USAGE.into()),
    };
    let home = config::config_home().ok_or("HOME is not set")?;
    let changes = plan(&home, mode)?;
    if changes.is_empty() {
        println!("Nothing to change.");
        return Ok(());
    }
    for change in &changes {
        describe(change)?;
    }
    if !yes && !confirmed()? {
        println!("Nothing was changed.");
        return Ok(());
    }
    commit(&home, &changes)?;
    println!("Done. Niri has already reloaded its config; log out and in to start Tivi.");
    Ok(())
}

/// Whether this session's Niri uses the files that setup writes.
pub(crate) fn done(home: &Path) -> bool {
    fs::read_to_string(home.join("niri/config.kdl"))
        .is_ok_and(|niri| niri.lines().any(|line| line.trim() == INCLUDE))
}

/// Puts another mode in the files. Niri reloads its own at once.
pub(crate) fn write_mode(home: &Path, mode: Mode) -> Result<(), Box<dyn Error>> {
    commit(home, &plan(home, Some(mode))?)
}

fn commit(home: &Path, changes: &[Change]) -> Result<(), Box<dyn Error>> {
    let before = keep(changes)?;
    if let Err(error) = apply(changes).and_then(|()| validate(&home.join("niri/config.kdl"))) {
        for change in &before {
            write(change)?;
        }
        return Err(format!("{error}\nYour files are as they were.").into());
    }
    Ok(())
}

/// Tivi's settings with another mode, and everything else as it was.
fn with_mode(contents: &str, mode: Mode) -> Result<String, Box<dyn Error>> {
    let mut document: toml_edit::DocumentMut = contents.parse()?;
    if document.get("mode").and_then(|mode| mode.as_str()) != Some(mode.word()) {
        document["mode"] = toml_edit::value(mode.word());
    }
    Ok(document.to_string())
}

fn plan(home: &Path, mode: Option<Mode>) -> Result<Vec<Change>, Box<dyn Error>> {
    let config = config::file(home);
    let niri = home.join("niri/config.kdl");
    let rules = home.join("niri/tivi.kdl");
    let current = read(&niri)?.ok_or_else(|| {
        format!(
            "{} does not exist. Start Niri once so it writes one.",
            niri.display()
        )
    })?;
    let mut wanted = Vec::new();
    // Tivi does some of its jobs in either mode.
    let off = mode.is_some();
    for path in configs(&niri)? {
        if let Some(contents) = read(&path)? {
            wanted.push((path, Some(shell(&contents, off))));
        }
    }
    let shelled = shell(&current, off);
    let without: String = shelled
        .split_inclusive('\n')
        .filter(|line| ![INCLUDE, DISPLAYS_INCLUDE].contains(&line.trim()))
        .collect();
    if let Some(mode) = mode {
        let settings = with_mode(&read(&config)?.unwrap_or_default(), mode)?;
        wanted.push((config, Some(settings)));
        let snippet = match mode {
            Mode::Pc => PC,
            Mode::Htpc => HTPC,
        };
        wanted.push((rules, Some(snippet.into())));
        for name in [DISPLAYS, INPUT] {
            let path = home.join("niri").join(name);
            if read(&path)?.is_none() {
                wanted.push((path, Some(HEADER.into())));
            }
        }
        let has = |include| shelled.lines().any(|line| line.trim() == include);
        let included = if has(INCLUDE) && has(DISPLAYS_INCLUDE) {
            shelled
        } else {
            let gap = if without.is_empty() || without.ends_with('\n') {
                ""
            } else {
                "\n"
            };
            // Last, so that its key bindings win.
            format!("{DISPLAYS_INCLUDE}\n{without}{gap}{INCLUDE}\n")
        };
        wanted.push((niri, Some(included)));
    } else {
        wanted.push((niri, Some(without)));
        wanted.push((rules, None));
        for name in [DISPLAYS, INPUT] {
            wanted.push((home.join("niri").join(name), None));
        }
        wanted.push((config, None));
    }
    let mut changes = Vec::new();
    for (path, contents) in wanted {
        if read(&path)? != contents {
            changes.push(Change { path, contents });
        }
    }
    Ok(changes)
}

/// The files beside Niri's main config and one folder down, which it may
/// include.
fn configs(niri: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    let mut folders = vec![(niri.parent().unwrap_or(niri).to_owned(), true)];
    while let Some((folder, deeper)) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                if deeper {
                    folders.push((path, false));
                }
            } else if path.extension().is_some_and(|kind| kind == "kdl")
                && path != niri
                && path != niri.with_file_name("tivi.kdl")
            {
                found.push(path);
            }
        }
    }
    found.sort();
    Ok(found)
}

/// Keeps Noctalia from starting, or lets it start again.
fn shell(contents: &str, off: bool) -> String {
    let (from, to) = if off {
        (NOCTALIA, NOCTALIA_OFF)
    } else {
        (NOCTALIA_OFF, NOCTALIA)
    };
    contents
        .split_inclusive('\n')
        .map(|line| {
            if line.trim() == from {
                line.replace(from, to)
            } else {
                line.to_owned()
            }
        })
        .collect()
}

fn read(path: &Path) -> Result<Option<String>, Box<dyn Error>> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display()).into()),
    }
}

fn describe(change: &Change) -> Result<(), Box<dyn Error>> {
    let old = read(&change.path)?;
    let path = change.path.display();
    match (&old, &change.contents) {
        (_, None) => println!("Remove {path}"),
        (None, Some(new)) => println!("Create {path}\n{}", marked(new.lines(), '+')),
        (Some(old), Some(new)) => {
            println!("Change {path}");
            let missing = |from: &str, other: &str, mark| {
                let other: Vec<_> = other.lines().collect();
                marked(from.lines().filter(|line| !other.contains(line)), mark)
            };
            print!("{}", missing(old, new, '-'));
            println!("{}", missing(new, old, '+'));
        }
    }
    Ok(())
}

fn marked<'a>(lines: impl Iterator<Item = &'a str>, mark: char) -> String {
    lines.map(|line| format!("  {mark} {line}\n")).collect()
}

fn confirmed() -> io::Result<bool> {
    print!("Make these changes? [y/N] ");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn keep(changes: &[Change]) -> Result<Vec<Change>, Box<dyn Error>> {
    changes
        .iter()
        .map(|change| {
            Ok(Change {
                path: change.path.clone(),
                contents: read(&change.path)?,
            })
        })
        .collect()
}

fn apply(changes: &[Change]) -> Result<(), Box<dyn Error>> {
    changes.iter().try_for_each(write)
}

fn write(change: &Change) -> Result<(), Box<dyn Error>> {
    // Dotfiles are often links, so follow them instead of replacing them.
    let path = fs::canonicalize(&change.path).unwrap_or_else(|_| change.path.clone());
    let Some(contents) = &change.contents else {
        return match fs::remove_file(&change.path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        };
    };
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut staged = path.clone().into_os_string();
    staged.push(".tivi-new");
    fs::write(&staged, contents)?;
    if let Ok(metadata) = fs::metadata(&path) {
        fs::set_permissions(&staged, metadata.permissions())?;
    }
    fs::rename(&staged, &path)?;
    Ok(())
}

fn validate(niri: &Path) -> Result<(), Box<dyn Error>> {
    let output = process::Command::new("niri")
        .arg("validate")
        .arg("-c")
        .arg(niri)
        .output()
        .map_err(|error| format!("Could not run niri: {error}"))?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        return Err(format!("Niri rejected the new config:\n{}", reason.trim()).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home(PathBuf);

    impl Home {
        fn new(name: &str, niri: &str) -> Self {
            let path = std::env::temp_dir().join(format!("tivi-setup-{}-{name}", process::id()));
            fs::create_dir_all(path.join("niri")).unwrap();
            fs::write(path.join("niri/config.kdl"), niri).unwrap();
            Self(path)
        }

        fn set(&self, mode: Option<Mode>) {
            apply(&plan(&self.0, mode).unwrap()).unwrap();
        }

        fn get(&self, path: &str) -> Option<String> {
            read(&self.0.join(path)).unwrap()
        }
    }

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn setup_is_repeatable_and_undo_restores_the_config() {
        let home = Home::new("undo", "input {\n}\n");
        home.set(Some(Mode::Pc));
        let niri = home.get("niri/config.kdl").unwrap();
        assert_eq!(
            niri,
            format!("{DISPLAYS_INCLUDE}\ninput {{\n}}\n{INCLUDE}\n")
        );
        assert!(plan(&home.0, Some(Mode::Pc)).unwrap().is_empty());
        home.set(None);
        assert_eq!(home.get("niri/config.kdl").unwrap(), "input {\n}\n");
        assert_eq!(home.get("niri/tivi.kdl"), None);
        assert_eq!(home.get("niri/tivi-input.kdl"), None);
        assert_eq!(home.get("tivi/config.toml"), None);
    }

    #[test]
    fn noctalia_stops_starting_until_undo() {
        let home = Home::new("noctalia", "include \"./cfg/start.kdl\"\n");
        let start = "// apps\n    spawn-at-startup \"noctalia\"\nspawn-at-startup \"other\"\n";
        fs::create_dir_all(home.0.join("niri/cfg")).unwrap();
        fs::write(home.0.join("niri/cfg/start.kdl"), start).unwrap();
        home.set(Some(Mode::Pc));
        let off = home.get("niri/cfg/start.kdl").unwrap();
        assert_eq!(
            off,
            format!("// apps\n    {NOCTALIA_OFF}\nspawn-at-startup \"other\"\n")
        );
        assert!(plan(&home.0, Some(Mode::Pc)).unwrap().is_empty());
        home.set(Some(Mode::Htpc));
        assert_eq!(home.get("niri/cfg/start.kdl").unwrap(), off);
        assert!(done(&home.0));
        home.set(None);
        assert!(!done(&home.0));
        assert_eq!(home.get("niri/cfg/start.kdl").unwrap(), start);
    }

    #[test]
    fn own_settings_survive_a_change_of_mode() {
        let home = Home::new("flags", "");
        let own = "mode = \"pc\"\n[flags]\nnotifications = true\n";
        fs::create_dir_all(home.0.join("tivi")).unwrap();
        fs::write(home.0.join("tivi/config.toml"), own).unwrap();
        home.set(Some(Mode::Pc));
        assert_eq!(home.get("tivi/config.toml").unwrap(), own);
        home.set(Some(Mode::Htpc));
        assert_eq!(
            home.get("tivi/config.toml").unwrap(),
            own.replace("pc", "htpc")
        );
    }

    #[test]
    fn linked_dotfiles_stay_linked() {
        let home = Home::new("links", "");
        let link = home.0.join("niri/config.kdl");
        let real = home.0.join("real.kdl");
        fs::rename(&link, &real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        home.set(Some(Mode::Htpc));
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(
            fs::read_to_string(&real).unwrap(),
            format!("{DISPLAYS_INCLUDE}\n{INCLUDE}\n")
        );
    }
}
