//! What the bar shows. Each part follows its own service and reports changes.

use std::collections::{BTreeSet, HashMap};
use std::num::NonZeroUsize;
use std::process::Stdio;
use std::time::Duration;

use iced::Subscription;
use iced::futures::channel::mpsc::Sender;
use iced::futures::future::BoxFuture;
use iced::futures::{FutureExt, SinkExt, Stream, StreamExt, stream};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::time;
use zbus::{Connection, MatchRule, MessageStream, OwnedObjectPath, OwnedVariant};

use crate::{device, overlay};

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const UPOWER: &str = "org.freedesktop.UPower";
const NETWORK: &str = "org.freedesktop.NetworkManager";
const NETWORK_PATH: &str = "/org/freedesktop/NetworkManager";
const BLUEZ: &str = "org.bluez";
const PROFILES: &str = "net.hadess.PowerProfiles";
const PROFILES_PATH: &str = "/net/hadess/PowerProfiles";
const PLAYER: &str = "org.mpris.MediaPlayer2";
const PLAYER_PATH: &str = "/org/mpris/MediaPlayer2";
const CALL_TIMEOUT: Duration = Duration::from_secs(3);
const RETRY: Duration = Duration::from_secs(5);
/// Services report one change as several signals.
const SETTLE: Duration = Duration::from_millis(80);
const BLANK: &str = "Unknown";

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Update {
    Desk(Desk),
    Battery(Option<Battery>),
    Network(Network),
    Bluetooth(Option<Bluetooth>),
    Sound(Sound),
    Profile(Option<String>),
    Media(Option<Media>),
    Notices(Notices),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Battery {
    pub(crate) percent: u32,
    pub(crate) charging: bool,
    /// Until empty, or until full when charging.
    pub(crate) minutes: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Network {
    pub(crate) wired: bool,
    pub(crate) has_wifi: bool,
    pub(crate) wifi_on: bool,
    pub(crate) wifi: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Bluetooth {
    pub(crate) adapter: String,
    pub(crate) on: bool,
    pub(crate) device: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Sound {
    pub(crate) percent: u32,
    pub(crate) muted: bool,
    /// `None` without a microphone.
    pub(crate) mic_muted: Option<bool>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Media {
    pub(crate) player: String,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) playing: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Notices {
    pub(crate) quiet: bool,
    /// Newest first.
    pub(crate) past: Vec<overlay::Past>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Desk {
    pub(crate) workspaces: Vec<Workspace>,
    pub(crate) windows: HashMap<u64, String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Workspace {
    pub(crate) id: u64,
    pub(crate) idx: u8,
    pub(crate) output: Option<String>,
    pub(crate) is_active: bool,
    pub(crate) is_focused: bool,
    #[serde(default)]
    pub(crate) is_urgent: bool,
    pub(crate) active_window_id: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct Window {
    id: u64,
    title: Option<String>,
}

#[derive(Debug, Deserialize)]
enum Change {
    WorkspacesChanged {
        workspaces: Vec<Workspace>,
    },
    WorkspaceActivated {
        id: u64,
        focused: bool,
    },
    WorkspaceActiveWindowChanged {
        workspace_id: u64,
        active_window_id: Option<u64>,
    },
    WorkspaceUrgencyChanged {
        id: u64,
        urgent: bool,
    },
    WindowsChanged {
        windows: Vec<Window>,
    },
    WindowOpenedOrChanged {
        window: Window,
    },
    WindowClosed {
        id: u64,
    },
}

impl Desk {
    fn apply(&mut self, change: Change) {
        match change {
            Change::WorkspacesChanged { mut workspaces } => {
                workspaces.sort_by_key(|workspace| workspace.idx);
                self.workspaces = workspaces;
            }
            Change::WorkspaceActivated { id, focused } => {
                let Some(output) = self.workspace(id).map(|found| found.output.clone()) else {
                    return;
                };
                for workspace in &mut self.workspaces {
                    if workspace.output == output {
                        workspace.is_active = workspace.id == id;
                    }
                    if focused {
                        workspace.is_focused = workspace.id == id;
                    }
                }
            }
            Change::WorkspaceActiveWindowChanged {
                workspace_id,
                active_window_id,
            } => {
                if let Some(workspace) = self.workspace(workspace_id) {
                    workspace.active_window_id = active_window_id;
                }
            }
            Change::WorkspaceUrgencyChanged { id, urgent } => {
                if let Some(workspace) = self.workspace(id) {
                    workspace.is_urgent = urgent;
                }
            }
            Change::WindowsChanged { windows } => {
                self.windows = windows.into_iter().map(Window::entry).collect();
            }
            Change::WindowOpenedOrChanged { window } => {
                let (id, title) = window.entry();
                self.windows.insert(id, title);
            }
            Change::WindowClosed { id } => {
                self.windows.remove(&id);
            }
        }
    }

    fn workspace(&mut self, id: u64) -> Option<&mut Workspace> {
        self.workspaces
            .iter_mut()
            .find(|workspace| workspace.id == id)
    }

    pub(crate) fn outputs(&self) -> BTreeSet<String> {
        self.workspaces
            .iter()
            .filter_map(|workspace| workspace.output.clone())
            .collect()
    }

    pub(crate) fn on<'a>(&'a self, output: &'a str) -> impl Iterator<Item = &'a Workspace> {
        self.workspaces
            .iter()
            .filter(move |workspace| workspace.output.as_deref() == Some(output))
    }

    /// The title of the window in use on a display.
    pub(crate) fn title(&self, output: &str) -> Option<&str> {
        let active = self.on(output).find(|workspace| workspace.is_active)?;
        let title = self.windows.get(&active.active_window_id?)?;
        Some(title.as_str()).filter(|title| !title.is_empty())
    }

    pub(crate) fn focused_output(&self) -> Option<&str> {
        self.workspaces
            .iter()
            .find(|workspace| workspace.is_focused)?
            .output
            .as_deref()
    }
}

impl Window {
    fn entry(self) -> (u64, String) {
        (self.id, self.title.unwrap_or_default().trim().to_owned())
    }
}

pub(crate) fn subscription() -> Subscription<Update> {
    Subscription::batch([
        Subscription::run(desk_changes),
        Subscription::run(sound_changes),
        Subscription::run(|| {
            follow(
                true,
                &[
                    "type='signal',sender='org.freedesktop.UPower',path='/org/freedesktop/UPower/devices/DisplayDevice'",
                ],
                battery,
            )
        }),
        Subscription::run(|| {
            follow(
                true,
                &[
                    "type='signal',sender='org.freedesktop.NetworkManager',interface='org.freedesktop.DBus.Properties',arg0='org.freedesktop.NetworkManager'",
                    "type='signal',sender='org.freedesktop.NetworkManager',interface='org.freedesktop.DBus.Properties',arg0='org.freedesktop.NetworkManager.Connection.Active'",
                ],
                network,
            )
        }),
        Subscription::run(|| {
            follow(
                true,
                &[
                    "type='signal',sender='org.bluez',interface='org.freedesktop.DBus.Properties',arg0='org.bluez.Adapter1'",
                    "type='signal',sender='org.bluez',interface='org.freedesktop.DBus.Properties',arg0='org.bluez.Device1'",
                    "type='signal',sender='org.bluez',interface='org.freedesktop.DBus.ObjectManager'",
                ],
                bluetooth,
            )
        }),
        Subscription::run(|| {
            follow(
                true,
                &[
                    "type='signal',sender='net.hadess.PowerProfiles',path='/net/hadess/PowerProfiles'",
                ],
                profile,
            )
        }),
        Subscription::run(|| {
            follow(
                false,
                &[
                    "type='signal',path='/org/mpris/MediaPlayer2',interface='org.freedesktop.DBus.Properties'",
                    "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0namespace='org.mpris.MediaPlayer2'",
                ],
                media,
            )
        }),
        Subscription::run(|| {
            follow(
                false,
                &[
                    "type='signal',path='/io/github/rfhold/Tivi/Overlay',member='HistoryChanged'",
                    "type='signal',sender='org.freedesktop.DBus',member='NameOwnerChanged',arg0='io.github.rfhold.Tivi.Overlay'",
                ],
                notices,
            )
        }),
    ])
}

type Read = for<'a> fn(&'a Connection) -> BoxFuture<'a, Update>;

fn follow(system: bool, rules: &'static [&'static str], read: Read) -> impl Stream<Item = Update> {
    iced::stream::channel(4, async move |mut output| {
        loop {
            if let Err(error) = follow_once(system, rules, read, &mut output).await {
                eprintln!("tivi bar: {error}");
            }
            time::sleep(RETRY).await;
        }
    })
}

async fn follow_once(
    system: bool,
    rules: &[&'static str],
    read: Read,
    output: &mut Sender<Update>,
) -> zbus::Result<()> {
    let connection = if system {
        Connection::system().await?
    } else {
        Connection::session().await?
    };
    let mut signals = stream::SelectAll::new();
    for rule in rules {
        let rule = MatchRule::try_from(*rule)?;
        signals.push(MessageStream::for_match_rule(rule, &connection, NonZeroUsize::new(8)).await?);
    }
    let mut last = None;
    loop {
        if let Ok(next) = time::timeout(CALL_TIMEOUT, read(&connection)).await
            && last.as_ref() != Some(&next)
        {
            last = Some(next.clone());
            let _ = output.send(next).await;
        }
        if signals.next().await.is_none() {
            return Ok(());
        }
        time::sleep(SETTLE).await;
        while let Some(Some(_)) = signals.next().now_or_never() {}
    }
}

type Properties = HashMap<String, OwnedVariant>;

async fn properties(
    connection: &Connection,
    service: &str,
    path: &str,
    interface: &str,
) -> Option<Properties> {
    let reply = connection
        .call_method(
            Some(service),
            path,
            Some(PROPERTIES),
            "GetAll",
            &(interface,),
        )
        .await
        .ok()?;
    reply.body().deserialize().ok()
}

fn take<T: TryFrom<OwnedVariant>>(properties: &mut Properties, name: &str) -> Option<T> {
    T::try_from(properties.remove(name)?).ok()
}

fn battery(connection: &Connection) -> BoxFuture<'_, Update> {
    Box::pin(async move {
        let found = properties(
            connection,
            UPOWER,
            "/org/freedesktop/UPower/devices/DisplayDevice",
            "org.freedesktop.UPower.Device",
        )
        .await;
        Update::Battery(found.and_then(|mut found| {
            take::<bool>(&mut found, "IsPresent")?.then_some(())?;
            let state = take::<u32>(&mut found, "State")?;
            let charging = matches!(state, 1 | 4 | 5);
            let left = if charging {
                "TimeToFull"
            } else {
                "TimeToEmpty"
            };
            Some(Battery {
                percent: take::<f64>(&mut found, "Percentage")?.round() as u32,
                charging,
                minutes: take::<i64>(&mut found, left)
                    .map(|seconds| (seconds / 60) as u32)
                    .filter(|minutes| *minutes > 0),
            })
        }))
    })
}

fn network(connection: &Connection) -> BoxFuture<'_, Update> {
    Box::pin(async move {
        let Some(mut found) = properties(connection, NETWORK, NETWORK_PATH, NETWORK).await else {
            return Update::Network(Network::default());
        };
        let mut network = Network {
            has_wifi: has_wifi(),
            wifi_on: take(&mut found, "WirelessEnabled").unwrap_or_default(),
            ..Network::default()
        };
        let active: Vec<OwnedObjectPath> =
            take(&mut found, "ActiveConnections").unwrap_or_default();
        for path in active {
            let interface = "org.freedesktop.NetworkManager.Connection.Active";
            let Some(mut active) = properties(connection, NETWORK, path.as_str(), interface).await
            else {
                continue;
            };
            if take::<u32>(&mut active, "State") != Some(2) {
                continue;
            }
            match take::<String>(&mut active, "Type").as_deref() {
                Some("802-3-ethernet") => network.wired = true,
                Some("802-11-wireless") => network.wifi = take(&mut active, "Id"),
                _ => {}
            }
        }
        Update::Network(network)
    })
}

fn has_wifi() -> bool {
    std::fs::read_dir("/sys/class/net").is_ok_and(|mut links| {
        links.any(|link| link.is_ok_and(|link| link.path().join("wireless").exists()))
    })
}

fn bluetooth(connection: &Connection) -> BoxFuture<'_, Update> {
    type Objects = HashMap<OwnedObjectPath, HashMap<String, Properties>>;
    Box::pin(async move {
        let reply = connection
            .call_method(
                Some(BLUEZ),
                "/",
                Some("org.freedesktop.DBus.ObjectManager"),
                "GetManagedObjects",
                &(),
            )
            .await
            .ok();
        let objects: Option<Objects> = reply.and_then(|reply| reply.body().deserialize().ok());
        let mut found: Option<Bluetooth> = None;
        let mut device = None;
        for (path, mut interfaces) in objects.unwrap_or_default() {
            if let Some(adapter) = interfaces.get_mut("org.bluez.Adapter1") {
                let on = take(adapter, "Powered").unwrap_or_default();
                if found.as_ref().is_none_or(|old| !old.on && on) {
                    found = Some(Bluetooth {
                        adapter: path.to_string(),
                        on,
                        device: None,
                    });
                }
            }
            if let Some(other) = interfaces.get_mut("org.bluez.Device1")
                && take(other, "Connected") == Some(true)
            {
                let name: Option<String> = take(other, "Alias");
                // Any order comes back, so settle on one.
                device = device.max(name);
            }
        }
        if let Some(found) = &mut found {
            found.device = device;
        }
        Update::Bluetooth(found)
    })
}

fn profile(connection: &Connection) -> BoxFuture<'_, Update> {
    Box::pin(async move {
        let found = properties(connection, PROFILES, PROFILES_PATH, PROFILES).await;
        Update::Profile(found.and_then(|mut found| take(&mut found, "ActiveProfile")))
    })
}

fn media(connection: &Connection) -> BoxFuture<'_, Update> {
    Box::pin(async move {
        let names = async {
            let bus = zbus::fdo::DBusProxy::new(connection).await.ok()?;
            bus.list_names().await.ok()
        };
        let mut best: Option<Media> = None;
        for name in names.await.unwrap_or_default() {
            let name = name.to_string();
            if !name.starts_with(PLAYER) || name.ends_with(".playerctld") {
                continue;
            }
            let Some(mut found) = properties(
                connection,
                &name,
                PLAYER_PATH,
                "org.mpris.MediaPlayer2.Player",
            )
            .await
            else {
                continue;
            };
            let state: Option<String> = take(&mut found, "PlaybackStatus");
            let playing = state.as_deref() == Some("Playing");
            if !playing && state.as_deref() != Some("Paused") {
                continue;
            }
            let mut about: Properties = take(&mut found, "Metadata").unwrap_or_default();
            let artists: Vec<String> = take(&mut about, "xesam:artist").unwrap_or_default();
            let title: String = take(&mut about, "xesam:title").unwrap_or_default();
            let next = Media {
                player: name,
                title: if title.trim().is_empty() {
                    BLANK.into()
                } else {
                    title
                },
                artist: artists.join(", "),
                playing,
            };
            let better = best
                .as_ref()
                .is_none_or(|old| (next.playing, &old.player) > (old.playing, &next.player));
            if better {
                best = Some(next);
            }
        }
        Update::Media(best)
    })
}

fn notices(connection: &Connection) -> BoxFuture<'_, Update> {
    Box::pin(async move {
        let reply = connection
            .call_method(
                Some(overlay::SERVICE),
                overlay::PATH,
                Some(overlay::SERVICE),
                "History",
                &(),
            )
            .await
            .ok();
        let (quiet, past) = reply
            .and_then(|reply| reply.body().deserialize().ok())
            .unwrap_or_default();
        Update::Notices(Notices { quiet, past })
    })
}

fn desk_changes() -> impl Stream<Item = Update> {
    iced::stream::channel(8, async |mut output| {
        loop {
            if let Err(error) = follow_desk(&mut output).await {
                eprintln!("tivi bar: Niri: {error}");
            }
            time::sleep(RETRY).await;
        }
    })
}

async fn follow_desk(output: &mut Sender<Update>) -> std::io::Result<()> {
    let path = std::env::var_os("NIRI_SOCKET").unwrap_or_default();
    let mut socket = BufReader::new(UnixStream::connect(path).await?);
    socket.write_all(b"\"EventStream\"\n").await?;
    let mut lines = socket.lines();
    let mut desk = Desk::default();
    let mut sent = None;
    while let Some(line) = lines.next_line().await? {
        // Events this does not know are of no interest.
        let Ok(change) = serde_json::from_str(&line) else {
            continue;
        };
        desk.apply(change);
        if sent.as_ref() != Some(&desk) && !desk.workspaces.is_empty() {
            sent = Some(desk.clone());
            let _ = output.send(Update::Desk(desk.clone())).await;
        }
    }
    Ok(())
}

fn sound_changes() -> impl Stream<Item = Update> {
    iced::stream::channel(4, async |mut output| {
        loop {
            if let Err(error) = follow_sound(&mut output).await {
                eprintln!("tivi bar: sound: {error}");
            }
            time::sleep(RETRY).await;
        }
    })
}

async fn follow_sound(output: &mut Sender<Update>) -> Result<(), String> {
    let mut events = Command::new("pactl")
        .arg("subscribe")
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| error.to_string())?;
    let mut lines = BufReader::new(events.stdout.take().ok_or("no events")?).lines();
    let mut last = None;
    loop {
        let (percent, muted) = device::read_volume().await?;
        let now = Sound {
            percent,
            muted,
            mic_muted: device::mic_muted().await,
        };
        if last.as_ref() != Some(&now) {
            last = Some(now.clone());
            let _ = output.send(Update::Sound(now)).await;
        }
        loop {
            let line = lines.next_line().await.map_err(|error| error.to_string())?;
            let line = line.ok_or("pactl stopped")?;
            if [" on sink #", " on source #", " on server"]
                .iter()
                .any(|kind| line.contains(kind))
            {
                break;
            }
        }
    }
}

async fn call<B>(
    system: bool,
    service: &str,
    path: &str,
    interface: &str,
    method: &str,
    body: &B,
) -> Result<(), String>
where
    B: serde::Serialize + zbus::DynamicType + Sync,
{
    let call = async {
        let connection = if system {
            Connection::system().await?
        } else {
            Connection::session().await?
        };
        connection
            .call_method(Some(service), path, Some(interface), method, body)
            .await
    };
    match time::timeout(CALL_TIMEOUT, call).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(format!("{service} did not answer")),
    }
}

pub(crate) async fn set_wifi(on: bool) -> Result<(), String> {
    let body = (NETWORK, "WirelessEnabled", zbus::Variant::from(on));
    call(true, NETWORK, NETWORK_PATH, PROPERTIES, "Set", &body).await
}

pub(crate) async fn set_bluetooth(adapter: String, on: bool) -> Result<(), String> {
    let body = ("org.bluez.Adapter1", "Powered", zbus::Variant::from(on));
    call(true, BLUEZ, &adapter, PROPERTIES, "Set", &body).await
}

pub(crate) async fn set_profile(name: &'static str) -> Result<(), String> {
    let body = (PROFILES, "ActiveProfile", zbus::Variant::from(name));
    call(true, PROFILES, PROFILES_PATH, PROPERTIES, "Set", &body).await
}

/// `method` is one of the player's, such as `PlayPause`.
pub(crate) async fn play(player: String, method: &'static str) -> Result<(), String> {
    let interface = "org.mpris.MediaPlayer2.Player";
    call(false, &player, PLAYER_PATH, interface, method, &()).await
}

/// Sends this to the player that is playing, or was last paused.
pub(crate) async fn control_media(method: &'static str) -> Result<(), String> {
    let connection = Connection::session()
        .await
        .map_err(|error| error.to_string())?;
    match media(&connection).await {
        Update::Media(Some(media)) => play(media.player, method).await,
        _ => Ok(()),
    }
}

pub(crate) async fn show_level(percent: u32, label: &str) -> Result<(), String> {
    history("Level", &(percent, label)).await
}

pub(crate) async fn set_quiet(quiet: bool) -> Result<(), String> {
    history("SetQuiet", &(quiet,)).await
}

pub(crate) async fn hold_toasts(held: bool) -> Result<(), String> {
    history("Hold", &(held,)).await
}

pub(crate) async fn dismiss(id: u32) -> Result<(), String> {
    history("Dismiss", &(id,)).await
}

pub(crate) async fn dismiss_all() -> Result<(), String> {
    history("DismissAll", &()).await
}

pub(crate) async fn invoke(id: u32) -> Result<(), String> {
    history("Invoke", &(id,)).await
}

async fn history<B>(method: &str, body: &B) -> Result<(), String>
where
    B: serde::Serialize + zbus::DynamicType + Sync,
{
    call(
        false,
        overlay::SERVICE,
        overlay::PATH,
        overlay::SERVICE,
        method,
        body,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desk(events: &[&str]) -> Desk {
        let mut desk = Desk::default();
        for event in events {
            desk.apply(serde_json::from_str(event).unwrap());
        }
        desk
    }

    const START: &str = r#"{"WorkspacesChanged":{"workspaces":[
        {"id":4,"idx":2,"name":null,"output":"DP-7","is_urgent":false,"is_active":false,"is_focused":false,"active_window_id":9},
        {"id":3,"idx":1,"name":null,"output":"DP-7","is_urgent":false,"is_active":true,"is_focused":true,"active_window_id":7},
        {"id":5,"idx":1,"name":null,"output":"eDP-1","is_urgent":false,"is_active":true,"is_focused":false,"active_window_id":null}]}}"#;
    const WINDOWS: &str =
        r#"{"WindowsChanged":{"windows":[{"id":7,"title":"one"},{"id":9,"title":null}]}}"#;

    #[test]
    fn workspaces_keep_to_their_display() {
        let desk = desk(&[START, WINDOWS]);
        let ids: Vec<_> = desk.on("DP-7").map(|workspace| workspace.id).collect();
        assert_eq!(ids, [3, 4]);
        assert_eq!(desk.title("DP-7"), Some("one"));
        assert_eq!(desk.title("eDP-1"), None);
        assert_eq!(desk.focused_output(), Some("DP-7"));
        assert_eq!(desk.outputs().len(), 2);
    }

    #[test]
    fn events_move_the_focus_and_the_title() {
        let mut desk = desk(&[
            START,
            WINDOWS,
            r#"{"WorkspaceActivated":{"id":4,"focused":true}}"#,
        ]);
        assert_eq!(desk.title("DP-7"), None);
        assert!(!desk.workspace(3).unwrap().is_active);
        assert!(desk.workspace(5).unwrap().is_active);
        for event in [
            r#"{"WindowOpenedOrChanged":{"window":{"id":9,"title":" two "}}}"#,
            r#"{"WorkspaceUrgencyChanged":{"id":5,"urgent":true}}"#,
        ] {
            desk.apply(serde_json::from_str(event).unwrap());
        }
        assert_eq!(desk.title("DP-7"), Some("two"));
        assert!(desk.workspace(5).unwrap().is_urgent);
        desk.apply(serde_json::from_str(r#"{"WindowClosed":{"id":9}}"#).unwrap());
        assert_eq!(desk.title("DP-7"), None);
    }

    #[test]
    fn unknown_events_are_skipped() {
        for line in [
            r#"{"Ok":"Handled"}"#,
            r#"{"ConfigLoaded":{"failed":false}}"#,
        ] {
            assert!(serde_json::from_str::<Change>(line).is_err());
        }
    }
}
