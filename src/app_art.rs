use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{Cursor, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::rc::Rc;

use iced::widget::{image, svg};

use crate::dots::Grid;
use crate::tray::Graphic;

const ICON_SIZE: u32 = 128;
const MAX_BYTES: u64 = 512 * 1024;
const CACHE_LIMIT: usize = 256;

#[derive(Clone)]
pub(crate) struct Art {
    pub(crate) graphic: Graphic,
    pub(crate) grid: Option<Rc<Grid>>,
}

impl Default for Art {
    fn default() -> Self {
        Self {
            graphic: Graphic::Fallback,
            grid: None,
        }
    }
}

thread_local! {
    static CACHE: RefCell<VecDeque<(String, Art)>> = const { RefCell::new(VecDeque::new()) };
}

pub(crate) fn get(icon: Option<&str>) -> Art {
    let Some(icon) = icon.filter(|icon| {
        !icon.is_empty() && icon.len() <= 4096 && !icon.chars().any(char::is_control)
    }) else {
        return Art::default();
    };
    CACHE.with_borrow_mut(|cache| {
        let entry = if let Some(index) = cache.iter().position(|(key, _)| key == icon) {
            cache.remove(index).expect("cached icon index")
        } else {
            if cache.len() == CACHE_LIMIT {
                cache.pop_front();
            }
            (icon.to_owned(), load(icon).unwrap_or_default())
        };
        let art = entry.1.clone();
        cache.push_back(entry);
        art
    })
}

fn load(icon: &str) -> Option<Art> {
    let path = Path::new(icon);
    if path.is_absolute() {
        return read(path);
    }
    if icon.starts_with('.')
        || !icon
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return None;
    }
    let name = icon
        .strip_suffix(".png")
        .or_else(|| icon.strip_suffix(".svg"))
        .unwrap_or(icon);
    ["hicolor", "Adwaita", "AdwaitaLegacy", "Papirus", "breeze"]
        .into_iter()
        .find_map(|theme| {
            let lookup = || {
                freedesktop_icons::lookup(name)
                    .with_size(ICON_SIZE as u16)
                    .with_theme(theme)
            };
            lookup()
                .find()
                .and_then(|path| read(&path))
                .or_else(|| lookup().force_svg().find().and_then(|path| read(&path)))
        })
}

fn read(path: &Path) -> Option<Art> {
    let extension = path.extension()?.to_str()?;
    if !matches!(extension, "png" | "svg") {
        return None;
    }
    // O_PATH avoids blocking on a FIFO or opening a device supplied as an Icon path.
    const O_PATH: i32 = 0o10000000;
    let inode = OpenOptions::new()
        .read(true)
        .custom_flags(O_PATH)
        .open(path)
        .ok()?;
    let metadata = inode.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(format!("/proc/self/fd/{}", inode.as_raw_fd()))
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_BYTES {
        return None;
    }
    match extension {
        "png" => {
            let mut reader =
                ::image::ImageReader::with_format(Cursor::new(bytes), ::image::ImageFormat::Png);
            let mut limits = ::image::Limits::default();
            limits.max_image_width = Some(1024);
            limits.max_image_height = Some(1024);
            limits.max_alloc = Some(12 * 1024 * 1024);
            reader.limits(limits);
            let decoded = reader.decode().ok()?;
            let image = if decoded.width().max(decoded.height()) > ICON_SIZE {
                decoded.thumbnail(ICON_SIZE, ICON_SIZE).into_rgba8()
            } else {
                decoded.into_rgba8()
            };
            let grid = Some(Rc::new(Grid::from_image(&image)));
            let graphic = Graphic::Raster(image::Handle::from_rgba(
                image.width(),
                image.height(),
                image.into_raw(),
            ));
            Some(Art { graphic, grid })
        }
        "svg" => {
            let source = std::str::from_utf8(&bytes).ok()?;
            if !self_contained_svg(source) {
                return None;
            }
            let grid = Grid::from_svg(source.as_bytes(), 60).map(Rc::new);
            let graphic = Graphic::Svg(svg::Handle::from_memory(bytes));
            Some(Art { graphic, grid })
        }
        _ => None,
    }
}

fn self_contained_svg(source: &str) -> bool {
    // Iced can resolve image links as local paths, even when they start with '#'.
    source
        .trim_start_matches(['\u{feff}', ' ', '\n', '\r', '\t'])
        .starts_with('<')
        && tags(source).any(|(name, _)| name == "svg")
        && !tags(source).any(|(name, _)| {
            matches!(
                name.rsplit(':').next(),
                Some("image" | "feImage" | "!DOCTYPE")
            )
        })
        && !source.contains(['\0', '&'])
        && source
            .as_bytes()
            .windows(4)
            .enumerate()
            .filter(|(_, word)| word.eq_ignore_ascii_case(b"href"))
            .all(|(index, _)| {
                let tail = source[index + 4..].trim_start();
                let Some(value) = tail.strip_prefix('=').map(str::trim_start) else {
                    return false;
                };
                let Some(quote @ ('"' | '\'')) = value.chars().next() else {
                    return false;
                };
                value[1..].split_once(quote).is_some_and(|(value, _)| {
                    value.strip_prefix('#').is_some_and(|id| {
                        !id.is_empty()
                            && id
                                .bytes()
                                .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
                    })
                })
            })
}

fn tags(source: &str) -> impl Iterator<Item = (&str, &str)> {
    source.split('<').skip(1).filter_map(|part| {
        let (tag, _) = part.split_once('>')?;
        let split = tag
            .char_indices()
            .skip(1)
            .find(|(_, ch)| ch.is_ascii_whitespace() || *ch == '/')
            .map_or(tag.len(), |(index, _)| index);
        Some(tag.split_at(split))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_svg_that_can_resolve_files() {
        assert!(self_contained_svg(
            r#"<svg xmlns="http://www.w3.org/2000/svg"/>"#
        ));
        assert!(self_contained_svg(
            r##"<svg><linearGradient xlink:href = '#brand'/><use href="#mark"/></svg>"##
        ));
        assert!(!self_contained_svg(
            r#"<svg><image href="/tmp/example.png"/></svg>"#
        ));
        assert!(!self_contained_svg(
            r##"<svg><filter><svg:feImage href="#fragment.png"/></filter></svg>"##
        ));
        assert!(!self_contained_svg(
            r#"<svg><use xlink:href="&#47;tmp/example.png"/></svg>"#
        ));
        assert!(!self_contained_svg(
            r#"<svg><linearGradient xlink:href="https://example.test/p.svg#brand"/></svg>"#
        ));
        assert!(!self_contained_svg("<not-svg></not-svg>"));
    }
}
