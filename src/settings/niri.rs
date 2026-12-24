//! Tivi's own two files in Niri's configuration. Niri replaces some sections
//! whole, so each saved section starts as a copy of the one in use.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use kdl::{KdlDocument, KdlEntry, KdlNode, KdlValue};

use crate::config;

/// Included first, since Niri uses the first entry for a display.
pub(crate) const DISPLAYS: &str = "tivi-displays.kdl";
/// Included last, since later input settings win.
pub(crate) const INPUT: &str = "tivi-input.kdl";
pub(crate) const HEADER: &str = "// Written by Tivi's settings.\n";
const DEPTH: usize = 8;

pub(super) struct Config {
    folder: PathBuf,
    /// Every top-level node in the order Niri reads them.
    nodes: Vec<KdlNode>,
}

impl Config {
    pub(super) fn load() -> Result<Self, String> {
        let home = config::config_home().ok_or("HOME is not set")?;
        Self::at(home.join("niri"))
    }

    fn at(folder: PathBuf) -> Result<Self, String> {
        let mut nodes = Vec::new();
        let main = folder.join("config.kdl");
        if main.exists() {
            gather(&main, DEPTH, &mut nodes)?;
        } else {
            // Niri runs with a config from elsewhere, which includes these.
            for name in [DISPLAYS, INPUT] {
                gather(&folder.join(name), DEPTH, &mut nodes)?;
            }
        }
        Ok(Self { folder, nodes })
    }

    /// Whether `tivi setup` made a place to save this.
    pub(super) fn saves(&self, file: &str) -> bool {
        self.folder.join(file).exists()
    }

    /// The last node at this path under `input`.
    pub(super) fn input(&self, path: &[&str]) -> Option<&KdlNode> {
        self.nodes
            .iter()
            .rev()
            .filter(|node| node.name().value() == "input")
            .find_map(|node| path.iter().try_fold(node, |node, name| child(node, name)))
    }

    pub(super) fn output(&self, names: &[&str]) -> Option<&KdlNode> {
        self.nodes.iter().find(|node| {
            node.name().value() == "output"
                && argument(node)
                    .and_then(KdlValue::as_string)
                    .is_some_and(|name| {
                        names.iter().any(|wanted| wanted.eq_ignore_ascii_case(name))
                    })
        })
    }

    /// Puts a section of `input` in Tivi's file.
    pub(super) fn save_input(&self, path: &[&str], section: KdlNode) -> Result<(), String> {
        self.edit(INPUT, |document| {
            let mut nodes = document.nodes_mut();
            for name in ["input"].iter().chain(path) {
                let index = position(nodes, name).unwrap_or_else(|| {
                    nodes.push(KdlNode::new(*name));
                    nodes.len() - 1
                });
                nodes = nodes[index].ensure_children().nodes_mut();
            }
            let name = section.name().value();
            nodes.retain(|node| node.name().value() != name);
            nodes.push(section.clone());
        })
    }

    pub(super) fn save_output(&self, names: &[&str], output: KdlNode) -> Result<(), String> {
        self.edit(DISPLAYS, |document| {
            document.nodes_mut().retain(|node| {
                !argument(node)
                    .and_then(KdlValue::as_string)
                    .is_some_and(|name| names.iter().any(|old| old.eq_ignore_ascii_case(name)))
            });
            document.nodes_mut().push(output.clone());
        })
    }

    fn edit(&self, name: &str, change: impl FnOnce(&mut KdlDocument)) -> Result<(), String> {
        let path = self.folder.join(name);
        let before = fs::read_to_string(&path).map_err(|error| match error.kind() {
            ErrorKind::NotFound => "Run “tivi setup” once to save changes like this.".to_owned(),
            _ => format!("{}: {error}", path.display()),
        })?;
        let mut document = parse(&path, before.strip_prefix(HEADER).unwrap_or(&before))?;
        change(&mut document);
        document.fmt();
        write(&path, &format!("{HEADER}{}\n", document.to_string().trim()))?;
        let main = self.folder.join("config.kdl");
        let checked = check(if main.exists() { &main } else { &path });
        if checked.is_err() {
            write(&path, &before)?;
        }
        checked
    }
}

fn check(path: &Path) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let output = Command::new("niri")
        .args(["validate", "-c"])
        .arg(path)
        .output()
        .map_err(|error| format!("Could not run niri: {error}"))?;
    if !output.status.success() {
        eprintln!("tivi: {}", String::from_utf8_lossy(&output.stderr).trim());
        return Err("Niri rejected this setting, so nothing was changed.".into());
    }
    Ok(())
}

fn write(path: &Path, contents: &str) -> Result<(), String> {
    // Dotfiles are often links, so follow them instead of replacing them.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    let staged = path.with_extension("kdl.tivi-new");
    fs::write(&staged, contents)
        .and_then(|()| fs::rename(&staged, &path))
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn parse(path: &Path, contents: &str) -> Result<KdlDocument, String> {
    contents
        .parse()
        .map_err(|error| format!("Could not read {}: {error}", path.display()))
}

fn gather(path: &Path, depth: usize, nodes: &mut Vec<KdlNode>) -> Result<(), String> {
    let contents = match fs::read_to_string(path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    for node in parse(path, &contents)?.nodes() {
        if node.name().value() != "include" {
            nodes.push(node.clone());
        } else if let Some(name) = argument(node).and_then(KdlValue::as_string)
            && depth > 0
        {
            let from = path.parent().unwrap_or(path);
            let included = match (name.strip_prefix("~/"), env::var_os("HOME")) {
                (Some(rest), Some(home)) => Path::new(&home).join(rest),
                _ => from.join(name),
            };
            gather(&included, depth - 1, nodes)?;
        }
    }
    Ok(())
}

fn position(nodes: &[KdlNode], name: &str) -> Option<usize> {
    nodes.iter().position(|node| node.name().value() == name)
}

pub(super) fn child<'a>(node: &'a KdlNode, name: &str) -> Option<&'a KdlNode> {
    let nodes = node.children()?.nodes();
    nodes.iter().rev().find(|node| node.name().value() == name)
}

/// The node's first plain argument.
pub(super) fn argument(node: &KdlNode) -> Option<&KdlValue> {
    node.entries()
        .iter()
        .find(|entry| entry.name().is_none())
        .map(KdlEntry::value)
}

/// Sets, replaces or, without entries, removes a child.
pub(super) fn set(node: &mut KdlNode, name: &str, entries: Option<Vec<KdlEntry>>) {
    let nodes = node.ensure_children().nodes_mut();
    nodes.retain(|node| node.name().value() != name);
    if let Some(entries) = entries {
        let mut child = KdlNode::new(name);
        for entry in entries {
            child.push(entry);
        }
        nodes.push(child);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let folder = env::temp_dir().join(format!("tivi-niri-{name}-{}", std::process::id()));
            fs::create_dir_all(folder.join("cfg")).unwrap();
            for (name, contents) in files {
                fs::write(folder.join(name), contents).unwrap();
            }
            Self(folder)
        }

        fn load(&self) -> Config {
            Config::at(self.0.clone()).unwrap()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_saved_section_keeps_what_it_did_not_change() {
        let folder = Folder::new(
            "input",
            &[
                (
                    "config.kdl",
                    "include \"./cfg/input.kdl\"\ninclude optional=true \"./no.kdl\"\ninclude \"./tivi-input.kdl\"\n",
                ),
                (
                    "cfg/input.kdl",
                    "input {\n    touchpad {\n        tap // yes\n        accel-speed 0.2\n    }\n}\n",
                ),
                (INPUT, HEADER),
            ],
        );
        let config = folder.load();
        let mut touchpad = config.input(&["touchpad"]).unwrap().clone();
        set(&mut touchpad, "tap", None);
        set(&mut touchpad, "dwt", Some(Vec::new()));
        config.save_input(&[], touchpad).unwrap();
        let mut delay = KdlNode::new("repeat-delay");
        delay.push(KdlValue::Base10(300));
        config.save_input(&["keyboard"], delay).unwrap();

        let config = folder.load();
        let touchpad = config.input(&["touchpad"]).unwrap();
        assert!(child(touchpad, "tap").is_none());
        assert!(child(touchpad, "dwt").is_some());
        let speed = child(touchpad, "accel-speed").and_then(argument).unwrap();
        assert_eq!(speed.as_f64(), Some(0.2));
        let delay = config.input(&["keyboard", "repeat-delay"]).unwrap();
        assert_eq!(argument(delay).unwrap().as_i64(), Some(300));
        let saved = fs::read_to_string(folder.0.join(INPUT)).unwrap();
        assert!(
            saved.starts_with(HEADER) && saved.matches("//").count() == 1,
            "{saved}"
        );
    }

    #[test]
    fn a_display_is_saved_once_whatever_its_name() {
        let folder = Folder::new(
            "output",
            &[
                (
                    "config.kdl",
                    "include \"./tivi-displays.kdl\"\noutput \"DP-1\" {\n    scale 2\n    max-bpc 8\n}\n",
                ),
                (DISPLAYS, HEADER),
            ],
        );
        let names = ["DP-1", "Dell Inc. U27 A1"];
        for scale in [1.5, 1.25] {
            let config = folder.load();
            let mut output = KdlNode::new("output");
            output.push(names[1]);
            if let Some(children) = config.output(&names).unwrap().children() {
                output.set_children(children.clone());
            }
            set(&mut output, "scale", Some(vec![scale.into()]));
            config.save_output(&names, output).unwrap();
        }
        let config = folder.load();
        let output = config.output(&names).unwrap();
        let scale = child(output, "scale").and_then(argument).unwrap();
        assert_eq!(scale.as_f64(), Some(1.25));
        assert!(child(output, "max-bpc").is_some());
        let saved = fs::read_to_string(folder.0.join(DISPLAYS)).unwrap();
        assert_eq!(saved.matches("output").count(), 1, "{saved}");
    }

    #[test]
    fn nothing_is_saved_before_setup() {
        let folder = Folder::new("unset", &[("config.kdl", "")]);
        let config = folder.load();
        assert!(!config.saves(INPUT));
        assert!(config.save_input(&[], KdlNode::new("mouse")).is_err());
        assert!(!folder.0.join(INPUT).exists());
    }
}
