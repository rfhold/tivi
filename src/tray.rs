use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read};
use std::num::NonZeroUsize;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use iced::Subscription;
use iced::futures::{SinkExt, Stream, StreamExt, stream};
use iced::widget::{image, svg};
use tokio::sync::mpsc;
use tokio::time::{self, Instant};
use zbus::connection::Builder;
use zbus::fdo::{self, DBusProxy, RequestNameFlags, RequestNameReply};
use zbus::message::{Header, Type};
use zbus::names::BusName;
use zbus::object_server::SignalEmitter;
use zbus::proxy::{self, CacheProperties, MethodFlags};
use zbus::{Connection, MatchRule, MessageStream, ObjectPath, OwnedVariant};

const WATCHER: &str = "org.kde.StatusNotifierWatcher";
const WATCHER_PATH: &str = "/StatusNotifierWatcher";
const ITEM: &str = "org.kde.StatusNotifierItem";
const ITEM_PATH: &str = "/StatusNotifierItem";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const DBUS: &str = "org.freedesktop.DBus";
const CALL_TIMEOUT: Duration = Duration::from_millis(750);
const RETRY: Duration = Duration::from_secs(3);
const RESCAN: Duration = Duration::from_secs(10);
const REFRESH_DELAY: Duration = Duration::from_millis(250);
const MAX_ITEMS: usize = 24;
const MAX_ADDRESS: usize = 512;
const MAX_TITLE: usize = 80;
const MAX_PROPERTIES: usize = 2 * 1024 * 1024;
const MAX_FILE: usize = 256 * 1024;
const MAX_THEME_PATH: usize = 1024;
const MAX_PIXMAP_SIDE: u32 = 256;
const ICON_SIZE: u32 = 24;

#[derive(Clone, Debug)]
pub(crate) struct Icon {
    pub(crate) title: String,
    pub(crate) graphic: Graphic,
}

#[derive(Clone, Debug)]
pub(crate) enum Graphic {
    Svg(svg::Handle),
    Raster(image::Handle),
    Fallback,
}

pub(crate) fn subscription() -> Subscription<Vec<Icon>> {
    Subscription::run(updates)
}

fn updates() -> impl Stream<Item = Vec<Icon>> {
    iced::stream::channel(1, async |mut output| {
        loop {
            if let Ok(Ok((connection, watcher))) = time::timeout(RETRY, connect()).await {
                let _ = watch(&connection, &watcher, &mut output).await;
            }
            if output.send(Vec::new()).await.is_err() {
                return;
            }
            time::sleep(RETRY).await;
        }
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Address {
    service: String,
    path: String,
}

impl Address {
    fn parse(value: &str, sender: Option<&str>) -> Option<Self> {
        if value.len() > MAX_ADDRESS {
            return None;
        }
        let (service, path) = if value.starts_with('/') {
            (sender?, value)
        } else if let Some(slash) = value.find('/') {
            value.split_at(slash)
        } else {
            (value, ITEM_PATH)
        };
        BusName::try_from(service).ok()?;
        ObjectPath::try_from(path).ok()?;
        Some(Self {
            service: service.to_owned(),
            path: path.to_owned(),
        })
    }

    fn id(&self) -> String {
        format!("{}{}", self.service, self.path)
    }
}

#[derive(Clone, Default)]
struct Watcher(Arc<Mutex<Registry>>);

#[derive(Default)]
struct Registry {
    items: Vec<(Address, String)>,
    hosts: Vec<(String, String)>,
}

#[zbus::interface(name = "org.kde.StatusNotifierWatcher")]
impl Watcher {
    async fn register_status_notifier_item(
        &self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let sender = caller(&header)?;
        let address = Address::parse(service, Some(sender))
            .filter(|_| service.starts_with('/') || !service.contains('/'))
            .ok_or_else(|| fdo::Error::InvalidArgs("Invalid item address".into()))?;
        check_owner(connection, &address.service, sender).await?;
        let id = address.id();
        {
            let mut registry = self.0.lock().unwrap();
            if registry.items.iter().any(|(item, _)| item == &address) {
                return Ok(());
            }
            if registry.items.len() >= MAX_ITEMS {
                return Err(fdo::Error::LimitsExceeded("Tray is full".into()));
            }
            registry.items.push((address, sender.to_owned()));
        }
        Self::status_notifier_item_registered(&emitter, &id).await?;
        Ok(())
    }

    async fn register_status_notifier_host(
        &self,
        service: &str,
        #[zbus(header)] header: Header<'_>,
        #[zbus(connection)] connection: &Connection,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        let sender = caller(&header)?;
        check_owner(connection, service, sender).await?;
        {
            let mut registry = self.0.lock().unwrap();
            if registry.hosts.iter().any(|(name, _)| name == service) {
                return Ok(());
            }
            if registry.hosts.len() >= MAX_ITEMS {
                return Err(fdo::Error::LimitsExceeded("Too many tray hosts".into()));
            }
            registry.hosts.push((service.to_owned(), sender.to_owned()));
        }
        Self::status_notifier_host_registered(&emitter).await?;
        Ok(())
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn registered_status_notifier_items(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap()
            .items
            .iter()
            .map(|(address, _)| address.id())
            .collect()
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn is_status_notifier_host_registered(&self) -> bool {
        !self.0.lock().unwrap().hosts.is_empty()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn protocol_version(&self) -> i32 {
        0
    }

    #[zbus(signal)]
    async fn status_notifier_item_registered(
        emitter: &SignalEmitter<'_>,
        item: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_item_unregistered(
        emitter: &SignalEmitter<'_>,
        item: &str,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_registered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn status_notifier_host_unregistered(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

impl Watcher {
    async fn owner_changed(&self, name: &str, old: &str, emitter: &SignalEmitter<'_>) {
        if old.is_empty() {
            return;
        }
        let (removed_items, removed_hosts) = {
            let mut registry = self.0.lock().unwrap();
            let lost =
                |service: &str, owner: &str| owner == old && (name == owner || name == service);
            let mut removed = Vec::new();
            registry.items.retain(|(item, owner)| {
                if lost(&item.service, owner) {
                    removed.push(item.id());
                    false
                } else {
                    true
                }
            });
            let count = registry.hosts.len();
            registry
                .hosts
                .retain(|(service, owner)| !lost(service, owner));
            (removed, count - registry.hosts.len())
        };
        for id in removed_items {
            let _ = Self::status_notifier_item_unregistered(emitter, &id).await;
        }
        for _ in 0..removed_hosts {
            let _ = Self::status_notifier_host_unregistered(emitter).await;
        }
    }
}

fn caller<'a>(header: &'a Header<'_>) -> fdo::Result<&'a str> {
    header
        .sender()
        .map(|name| name.as_str())
        .ok_or_else(|| fdo::Error::AccessDenied("Missing caller".into()))
}

async fn check_owner(connection: &Connection, service: &str, sender: &str) -> fdo::Result<()> {
    if service == sender {
        return Ok(());
    }
    let name = (service.len() <= MAX_ADDRESS)
        .then(|| BusName::try_from(service).ok())
        .flatten()
        .ok_or_else(|| fdo::Error::InvalidArgs("Invalid service name".into()))?;
    let owner = DBusProxy::new(connection)
        .await?
        .get_name_owner(name)
        .await?;
    if owner.as_str() != sender {
        return Err(fdo::Error::AccessDenied(
            "Caller does not own service".into(),
        ));
    }
    Ok(())
}

async fn connect() -> zbus::Result<(Connection, Watcher)> {
    let watcher = Watcher::default();
    let connection = Builder::session()
        .method_timeout(CALL_TIMEOUT)
        .serve_at(WATCHER_PATH, watcher.clone())
        .build()
        .await?;
    Ok((connection, watcher))
}

async fn watch(
    connection: &Connection,
    watcher: &Watcher,
    output: &mut iced::futures::channel::mpsc::Sender<Vec<Icon>>,
) -> zbus::Result<()> {
    let host = format!(
        "org.kde.StatusNotifierHost-{}-{}",
        std::process::id(),
        connection
            .unique_name()
            .unwrap()
            .as_str()
            .trim_start_matches(':')
            .replace('.', "-")
    );
    connection
        .request_name_with_flags(host.as_str(), RequestNameFlags::DO_NOT_QUEUE)
        .await?;

    let (changed, mut changes) = mpsc::channel(1);
    let signals = signals(connection, watcher, changed);
    let refresh = async {
        let mut watcher_owner = None;
        let mut previous = Vec::new();
        loop {
            let next = time::timeout(RETRY, async {
                let owner = register_host(connection, &host, &mut watcher_owner).await?;
                snapshot(connection, &owner).await
            })
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
            if next != previous {
                if output
                    .send(next.iter().map(DisplayIcon::icon).collect())
                    .await
                    .is_err()
                {
                    return Ok(());
                }
                previous = next;
            }
            let started = Instant::now();
            tokio::select! {
                _ = changes.recv() => time::sleep_until(started + REFRESH_DELAY).await,
                _ = time::sleep(RESCAN) => {}
            }
        }
    };
    tokio::select! {
        result = signals => result,
        result = refresh => result,
    }
}

async fn signals(
    connection: &Connection,
    watcher: &Watcher,
    changed: mpsc::Sender<()>,
) -> zbus::Result<()> {
    let signal = || MatchRule::builder().msg_type(Type::Signal);
    let rules = [
        signal()
            .interface(DBUS)
            .sender(DBUS)
            .member("NameOwnerChanged")
            .build()?,
        signal().interface(WATCHER).path(WATCHER_PATH).build()?,
        signal().interface(ITEM).build()?,
        signal()
            .interface(PROPERTIES)
            .member("PropertiesChanged")
            .build()?,
    ];
    let mut streams = stream::SelectAll::new();
    for rule in rules {
        streams.push(MessageStream::for_match_rule(rule, connection, NonZeroUsize::new(8)).await?);
    }
    let emitter = SignalEmitter::new(connection, WATCHER_PATH)?;
    while let Some(message) = streams.next().await {
        let message = message?;
        let header = message.header();
        let body = message.body();
        match header.interface().map(|name| name.as_str()) {
            Some(DBUS) => {
                if header
                    .sender()
                    .is_some_and(|sender| sender.as_str() == DBUS)
                    && body.data().len() <= MAX_ADDRESS * 3
                    && let Ok((name, old, _)) = body.deserialize::<(&str, &str, &str)>()
                {
                    watcher.owner_changed(name, old, &emitter).await;
                } else {
                    continue;
                }
            }
            Some(PROPERTIES) if body.deserialize_ignore_signature::<&str>().ok() != Some(ITEM) => {
                continue;
            }
            _ => {}
        }
        let _ = changed.try_send(());
    }
    Ok(())
}

async fn register_host(
    connection: &Connection,
    host: &str,
    previous: &mut Option<String>,
) -> zbus::Result<String> {
    let dbus = DBusProxy::new(connection).await?;
    let owner = match dbus.get_name_owner(BusName::try_from(WATCHER)?).await {
        Ok(owner) => owner.as_str().to_owned(),
        Err(fdo::Error::NameHasNoOwner(_)) => {
            match connection
                .request_name_with_flags(WATCHER, RequestNameFlags::DO_NOT_QUEUE)
                .await?
            {
                RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner => {
                    connection.unique_name().unwrap().as_str().to_owned()
                }
                _ => dbus
                    .get_name_owner(BusName::try_from(WATCHER)?)
                    .await?
                    .as_str()
                    .to_owned(),
            }
        }
        Err(error) => return Err(error.into()),
    };
    if previous.as_ref() != Some(&owner) {
        let watcher = proxy::Builder::<zbus::Proxy<'_>>::new(connection)
            .destination(WATCHER)
            .path(WATCHER_PATH)
            .interface(WATCHER)
            .cache_properties(CacheProperties::No)
            .build()
            .await?;
        watcher
            .call_with_flags::<_, _, ()>(
                "RegisterStatusNotifierHost",
                MethodFlags::NO_AUTO_START,
                &(host,),
            )
            .await?;
        *previous = Some(owner.clone());
    }
    Ok(owner)
}

async fn snapshot(connection: &Connection, watcher_owner: &str) -> zbus::Result<Vec<DisplayIcon>> {
    let message = connection
        .call_method(
            Some(watcher_owner),
            WATCHER_PATH,
            Some(PROPERTIES),
            "Get",
            &(WATCHER, "RegisteredStatusNotifierItems"),
        )
        .await?;
    if message.body().data().len() > MAX_ITEMS * MAX_ADDRESS * 4 {
        return Ok(Vec::new());
    }
    let items = Vec::<String>::try_from(message.body().deserialize::<OwnedVariant>()?)?;
    let mut addresses = Vec::new();
    for address in items
        .iter()
        .take(MAX_ITEMS)
        .filter_map(|item| Address::parse(item, None))
    {
        if !addresses.contains(&address) {
            addresses.push(address);
        }
    }
    Ok(stream::iter(addresses)
        .map(|address| async move { load_icon(connection, &address).await })
        .buffered(MAX_ITEMS)
        .filter_map(async |icon| icon)
        .collect()
        .await)
}

#[derive(PartialEq, Eq)]
struct DisplayIcon {
    title: String,
    visual: Visual,
}

impl DisplayIcon {
    fn icon(&self) -> Icon {
        let graphic = match &self.visual {
            Visual::Svg(bytes) => Graphic::Svg(svg::Handle::from_memory(bytes.clone())),
            Visual::Raster(width, height, pixels) => {
                Graphic::Raster(image::Handle::from_rgba(*width, *height, pixels.clone()))
            }
            Visual::Fallback => Graphic::Fallback,
        };
        Icon {
            title: self.title.clone(),
            graphic,
        }
    }
}

#[derive(PartialEq, Eq)]
enum Visual {
    Svg(Vec<u8>),
    Raster(u32, u32, Vec<u8>),
    Fallback,
}

async fn load_icon(connection: &Connection, address: &Address) -> Option<DisplayIcon> {
    // Call only live owners so a stale registration cannot start an application.
    let service = BusName::try_from(address.service.as_str()).ok()?;
    let owner = match service {
        BusName::Unique(owner) => owner,
        service => DBusProxy::new(connection)
            .await
            .ok()?
            .get_name_owner(service)
            .await
            .ok()?
            .into_inner(),
    };
    let message = connection
        .call_method(
            Some(owner),
            address.path.as_str(),
            Some(PROPERTIES),
            "GetAll",
            &(ITEM,),
        )
        .await
        .ok()?;
    let body = message.body();
    if body.data().len() > MAX_PROPERTIES {
        return None;
    }
    let mut properties = body.deserialize::<HashMap<String, OwnedVariant>>().ok()?;
    let text = |key| {
        properties
            .get(key)
            .and_then(|value| <&str>::try_from(value).ok())
    };
    let status = text("Status");
    if status == Some("Passive") {
        return None;
    }
    let attention = status == Some("NeedsAttention");
    let title = [text("Title"), text("Id"), Some(address.service.as_str())]
        .into_iter()
        .flatten()
        .find(|title| !title.trim().is_empty())?
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_TITLE)
        .collect();

    let theme_path = properties.remove("IconThemePath");
    let theme_path = theme_path
        .as_ref()
        .and_then(|value| <&str>::try_from(value).ok());
    let mut visual = |name, pixmap| {
        properties
            .remove(name)
            .as_ref()
            .and_then(|value| <&str>::try_from(value).ok())
            .and_then(|name| named_icon(name, theme_path))
            .or_else(|| {
                let pixmaps = Vec::<Pixmap>::try_from(properties.remove(pixmap)?).ok()?;
                decode_pixmap(pixmaps)
            })
    };
    let visual = attention
        .then(|| visual("AttentionIconName", "AttentionIconPixmap"))
        .flatten()
        .or_else(|| visual("IconName", "IconPixmap"))
        .unwrap_or(Visual::Fallback);
    Some(DisplayIcon { title, visual })
}

type Pixmap = (i32, i32, Vec<u8>);

fn decode_pixmap(pixmaps: Vec<Pixmap>) -> Option<Visual> {
    let (width, height, mut pixels) = pixmaps
        .into_iter()
        .filter_map(|(w, h, pixels)| {
            let (w, h) = (u32::try_from(w).ok()?, u32::try_from(h).ok()?);
            (w != 0
                && w <= MAX_PIXMAP_SIDE
                && h != 0
                && h <= MAX_PIXMAP_SIDE
                && pixels.len() == (w * h * 4) as usize)
                .then_some((w, h, pixels))
        })
        .min_by_key(|(w, h, _)| (w.max(h).abs_diff(ICON_SIZE), w != h))?;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.rotate_left(1);
    }
    Some(Visual::Raster(width, height, pixels))
}

fn named_icon(name: &str, theme_path: Option<&str>) -> Option<Visual> {
    if name.is_empty()
        || name.len() > 128
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        || name.starts_with('.')
    {
        return None;
    }
    if let Some(visual) = theme_path.and_then(|root| private_icon(name, root)) {
        return Some(visual);
    }
    let lookup = || freedesktop_icons::lookup(name).with_size(ICON_SIZE as u16);
    lookup()
        .find()
        .or_else(|| lookup().with_theme("Adwaita").find())
        .and_then(|path| {
            if !fs::metadata(&path).ok()?.is_file() {
                return None;
            }
            read_icon(&path, File::open(&path).ok()?, false)
        })
}

fn private_icon(name: &str, root: &str) -> Option<Visual> {
    if root.len() > MAX_THEME_PATH || root.chars().any(char::is_control) {
        return None;
    }
    let root = Path::new(root);
    if !root.is_absolute() || root.components().any(|part| part == Component::ParentDir) {
        return None;
    }
    let root = fs::canonicalize(root).ok()?;
    if root.parent().is_none() || !root.is_dir() {
        return None;
    }
    let find = |directory: &Path| {
        if name.ends_with(".svg") || name.ends_with(".png") {
            return private_file(&root, &directory.join(name));
        }
        ["svg", "png"].into_iter().find_map(|extension| {
            private_file(&root, &directory.join(format!("{name}.{extension}")))
        })
    };
    if let Some(visual) = find(&root) {
        return Some(visual);
    }
    for theme in ["hicolor", "", "icons/hicolor"] {
        let theme = root.join(theme);
        if !theme.is_dir() {
            continue;
        }
        for size in [
            "24x24", "22x22", "32x32", "scalable", "16x16", "48x48", "64x64", "128x128", "256x256",
        ] {
            for context in ["apps", "status"] {
                if let Some(visual) = find(&theme.join(size).join(context)) {
                    return Some(visual);
                }
            }
        }
    }
    None
}

fn private_file(root: &Path, path: &Path) -> Option<Visual> {
    // O_PATH inspects the resolved inode without opening a device or blocking on a FIFO.
    const O_PATH: i32 = 0o10000000;
    let inode = OpenOptions::new()
        .read(true)
        .custom_flags(O_PATH)
        .open(path)
        .ok()?;
    if !inode.metadata().ok()?.is_file() {
        return None;
    }
    let fd = format!("/proc/self/fd/{}", inode.as_raw_fd());
    if !fs::read_link(&fd).ok()?.starts_with(root) {
        return None;
    }
    read_icon(path, File::open(fd).ok()?, true)
}

fn read_icon(path: &Path, file: File, private: bool) -> Option<Visual> {
    let ext = path.extension()?.to_str()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > MAX_FILE as u64 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take((MAX_FILE + 1) as u64)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > MAX_FILE {
        return None;
    }
    match ext {
        "svg" if !private || self_contained_svg(&bytes) => Some(Visual::Svg(bytes)),
        "png" => {
            let mut reader =
                ::image::ImageReader::with_format(Cursor::new(bytes), ::image::ImageFormat::Png);
            let mut limits = ::image::Limits::default();
            limits.max_image_width = Some(MAX_PIXMAP_SIDE);
            limits.max_image_height = Some(MAX_PIXMAP_SIDE);
            limits.max_alloc = Some(4 * 1024 * 1024);
            reader.limits(limits);
            let rgba = reader.decode().ok()?.into_rgba8();
            Some(Visual::Raster(rgba.width(), rgba.height(), rgba.into_raw()))
        }
        _ => None,
    }
}

fn self_contained_svg(bytes: &[u8]) -> bool {
    // Iced's SVG renderer resolves hrefs as local files. Do not pass it private SVG
    // references (including entity-escaped markup) or compressed/non-UTF-8 SVG.
    std::str::from_utf8(bytes).is_ok_and(|svg| svg.trim_start().starts_with('<'))
        && !bytes.contains(&0)
        && !bytes.contains(&b'&')
        && !bytes
            .windows(4)
            .any(|word| word.eq_ignore_ascii_case(b"href"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::futures::pin_mut;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const PRIVATE_ICON: &str = "tivi-private-tray-fixture";
    const PRIVATE_SVG: &[u8] =
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24"><path fill="#37a5f5" d="M0 0h24v24H0z"/></svg>"##;

    struct TestDirectory(PathBuf);

    impl TestDirectory {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            loop {
                let path = std::env::temp_dir().join(format!(
                    "tivi-tray-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                ));
                match fs::create_dir(&path) {
                    Ok(()) => return Self(path),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => panic!("could not create tray fixture directory: {error}"),
                }
            }
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn pixmaps_validate_dimensions_and_convert_network_argb_to_rgba() {
        let mut closest = vec![0; (24 * 24 * 4) as usize];
        closest[..4].copy_from_slice(&[0xa5, 0x11, 0x40, 0x93]);
        let candidates = vec![
            (-3, 2, vec![0; 24]),
            (i32::MAX, i32::MAX, Vec::new()),
            (24, 24, vec![1, 2, 3, 4]),
            (1, 1, vec![1, 2, 3, 4]),
            (24, 24, closest),
        ];
        let Some(Visual::Raster(width, height, pixels)) = decode_pixmap(candidates) else {
            panic!("expected a valid pixmap");
        };
        assert_eq!((width, height), (24, 24));
        assert_eq!(&pixels[..4], &[0x11, 0x40, 0x93, 0xa5]);
        assert!(decode_pixmap(vec![(0, 1, Vec::new()), (257, 1, vec![0; 257 * 4])]).is_none());
    }

    #[test]
    fn normalizes_standard_item_addresses() {
        assert_eq!(
            Address::parse("/CustomItem", Some(":1.2")).unwrap().id(),
            ":1.2/CustomItem"
        );
        assert_eq!(
            Address::parse("org.example.App", None).unwrap().id(),
            "org.example.App/StatusNotifierItem"
        );
        assert_eq!(
            Address::parse("org.example.App/CustomItem", None)
                .unwrap()
                .id(),
            "org.example.App/CustomItem"
        );
        assert!(Address::parse("/MissingSender", None).is_none());
        assert!(Address::parse("org.example.App/../../invalid", None).is_none());
        assert!(Address::parse(&"a".repeat(MAX_ADDRESS + 1), None).is_none());
    }

    #[test]
    fn private_theme_only_reads_bounded_self_contained_icons_under_its_root() {
        let theme = TestDirectory::new();
        let other = TestDirectory::new();
        let root = theme.0.to_str();
        let direct = theme.0.join(format!("{PRIVATE_ICON}.svg"));
        fs::write(&direct, PRIVATE_SVG).unwrap();
        assert!(matches!(
            named_icon(PRIVATE_ICON, root),
            Some(Visual::Svg(bytes)) if bytes == PRIVATE_SVG
        ));
        assert!(named_icon(&format!("../{PRIVATE_ICON}"), root).is_none());
        assert!(named_icon(PRIVATE_ICON, Some("relative")).is_none());
        fs::write(&direct, vec![b' '; MAX_FILE + 1]).unwrap();
        assert!(named_icon(PRIVATE_ICON, root).is_none());
        fs::write(
            &direct,
            br#"<svg xmlns="http://www.w3.org/2000/svg"><image href="/dev/zero"/></svg>"#,
        )
        .unwrap();
        assert!(named_icon(PRIVATE_ICON, root).is_none());
        fs::remove_file(&direct).unwrap();
        let outside = other.0.join("outside.svg");
        fs::write(&outside, PRIVATE_SVG).unwrap();
        std::os::unix::fs::symlink(outside, &direct).unwrap();
        assert!(named_icon(PRIVATE_ICON, root).is_none());
        fs::remove_file(&direct).unwrap();
        std::os::unix::fs::symlink(&other.0, theme.0.join("hicolor")).unwrap();
        let outside_theme = other.0.join("24x24/apps");
        fs::create_dir_all(&outside_theme).unwrap();
        fs::write(
            outside_theme.join(format!("{PRIVATE_ICON}.svg")),
            PRIVATE_SVG,
        )
        .unwrap();
        assert!(named_icon(PRIVATE_ICON, root).is_none());
    }

    struct Fixture {
        title: Arc<Mutex<&'static str>>,
        theme_path: String,
    }

    #[zbus::interface(name = "org.kde.StatusNotifierItem")]
    impl Fixture {
        #[zbus(property)]
        fn title(&self) -> &str {
            *self.title.lock().unwrap()
        }

        #[zbus(property)]
        fn icon_theme_path(&self) -> &str {
            &self.theme_path
        }

        #[zbus(property)]
        fn icon_name(&self) -> &str {
            if self.title() == "Fixture B" {
                PRIVATE_ICON
            } else {
                ""
            }
        }

        #[zbus(property)]
        fn icon_pixmap(&self) -> Vec<Pixmap> {
            if self.title() == "Fixture B" {
                Vec::new()
            } else {
                vec![(1, 1, vec![0xff, 0x12, 0xb3, 0xe4])]
            }
        }
    }

    #[tokio::test]
    #[ignore = "requires a fresh session bus: dbus-run-session -- cargo test tray_lifetime -- --ignored"]
    async fn tray_lifetime() {
        let mut first = Box::pin(updates());
        let title = Arc::new(Mutex::new("Fixture A"));
        let name = "org.example.TiviFixture";
        let theme = TestDirectory::new();
        let icons = theme.0.join("hicolor/24x24/status");
        fs::create_dir_all(&icons).unwrap();
        fs::write(icons.join(format!("{PRIVATE_ICON}.svg")), PRIVATE_SVG).unwrap();
        let fixture = Builder::session()
            .method_timeout(CALL_TIMEOUT)
            .name(name)
            .serve_at(
                ITEM_PATH,
                Fixture {
                    title: title.clone(),
                    theme_path: theme.0.to_str().unwrap().to_owned(),
                },
            )
            .build()
            .await
            .unwrap();
        let dbus = DBusProxy::new(&fixture).await.unwrap();

        let registered = async {
            let name = BusName::try_from(WATCHER).unwrap();
            for _ in 0..20 {
                if dbus.name_has_owner(name.clone()).await.unwrap() {
                    fixture
                        .call_method(
                            Some(WATCHER),
                            WATCHER_PATH,
                            Some(WATCHER),
                            "RegisterStatusNotifierItem",
                            &("org.example.TiviFixture",),
                        )
                        .await
                        .unwrap();
                    return;
                }
                time::sleep(Duration::from_millis(50)).await;
            }
            panic!("watcher never acquired its name")
        };
        let (icons, ()) = tokio::join!(time::timeout(RETRY, first.next()), registered);
        let icons = icons.unwrap().unwrap();
        assert_eq!(icons.len(), 1);
        assert_eq!(icons[0].title, "Fixture A");
        assert!(matches!(
            &icons[0].graphic,
            Graphic::Raster(image::Handle::Rgba { pixels, .. })
                if pixels[..] == [0x12, 0xb3, 0xe4, 0xff]
        ));

        let second = updates();
        pin_mut!(second);
        let icons = time::timeout(RETRY, second.next()).await.unwrap().unwrap();
        assert_eq!(icons.len(), 1);
        assert_eq!(icons[0].title, "Fixture A");

        *title.lock().unwrap() = "Fixture B";
        fixture
            .emit_signal(None::<&str>, ITEM_PATH, ITEM, "NewIcon", &())
            .await
            .unwrap();
        let (first_update, second_update) = tokio::join!(
            time::timeout(RETRY, first.next()),
            time::timeout(RETRY, second.next())
        );
        let expected = svg::Handle::from_memory(PRIVATE_SVG);
        for update in [first_update, second_update] {
            let icons = update.unwrap().unwrap();
            assert_eq!(icons.len(), 1);
            assert_eq!(icons[0].title, "Fixture B");
            assert!(matches!(&icons[0].graphic, Graphic::Svg(handle) if handle == &expected));
        }

        fixture.close().await.unwrap();
        let (first_drop, second_drop) = tokio::join!(
            time::timeout(RETRY, first.next()),
            time::timeout(RETRY, second.next())
        );
        assert!(first_drop.unwrap().unwrap().is_empty());
        assert!(second_drop.unwrap().unwrap().is_empty());

        let observer = Builder::session()
            .method_timeout(CALL_TIMEOUT)
            .build()
            .await
            .unwrap();
        let registered = observer
            .call_method(
                Some(WATCHER),
                WATCHER_PATH,
                Some(PROPERTIES),
                "Get",
                &(WATCHER, "RegisteredStatusNotifierItems"),
            )
            .await
            .unwrap();
        let registered =
            Vec::<String>::try_from(registered.body().deserialize::<OwnedVariant>().unwrap())
                .unwrap();
        assert!(registered.is_empty());
    }
}
