//! `tivi idle`: locks when nobody is there or the laptop sleeps, and what the
//! lock screen shares with it.

use std::error::Error;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::process::Stdio;
use std::time::Duration;

use iced::futures::StreamExt;
use smithay_client_toolkit::reexports::client::globals::{GlobalListContents, registry_queue_init};
use smithay_client_toolkit::reexports::client::protocol::{wl_registry, wl_seat};
use smithay_client_toolkit::reexports::client::{Connection, Dispatch, QueueHandle};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tokio::time::{Instant, MissedTickBehavior};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use zbus::MatchRule;
use zbus::{OwnedFd, OwnedObjectPath};

use crate::{config, device};

const LOGIN: &str = "org.freedesktop.login1";
const LOGIN_PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const AWAY: Duration = Duration::from_secs(30);
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Signal {
    Lock,
    Unlock,
    Sleeping,
    Woke,
    Idle(Wait, bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// Long enough to darken a screen that is already locked.
    Away,
    Lock,
    Sleep,
}

/// Tells systemd that the lock screen is up.
pub(crate) fn ready() {
    let Some(path) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    let sent = UnixDatagram::unbound().and_then(|socket| {
        let address = match path.as_bytes() {
            [b'@', name @ ..] => SocketAddr::from_abstract_name(name)?,
            _ => SocketAddr::from_pathname(&path)?,
        };
        socket.send_to_addr(b"READY=1", &address)
    });
    if let Err(error) = sent {
        eprintln!("tivi: could not report ready: {error}");
    }
}

/// Returns once the lock screen covers the displays.
pub(crate) async fn lock() -> Result<(), String> {
    let status = tokio::process::Command::new("systemctl")
        .args(["--user", "start", "tivi-lock.service"])
        .stdin(Stdio::null())
        .status()
        .await
        .map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("the lock screen did not start".into())
    }
}

async fn locked() -> bool {
    tokio::process::Command::new("systemctl")
        .args(["--user", "--quiet", "is-active", "tivi-lock.service"])
        .status()
        .await
        .is_ok_and(|status| status.success())
}

/// Follows what logind asks of this person's sessions.
pub(crate) async fn watch(signals: &UnboundedSender<Signal>) -> zbus::Result<()> {
    let connection = zbus::Connection::system().await?;
    let rule = MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .sender(LOGIN)
        .build()?;
    let mut stream = zbus::MessageStream::for_match_rule(rule, &connection, None).await?;
    // SAFETY: getuid cannot fail and touches no memory.
    let me = unsafe { libc::getuid() };
    while let Some(message) = stream.next().await {
        let message = message?;
        let header = message.header();
        let member = header.member().map(|name| name.as_str());
        let signal = match (header.interface().map(|name| name.as_str()), member) {
            (Some(MANAGER), Some("PrepareForSleep")) => {
                if message.body().deserialize::<bool>()? {
                    Signal::Sleeping
                } else {
                    Signal::Woke
                }
            }
            (Some(SESSION), Some(word @ ("Lock" | "Unlock"))) => {
                let Some(path) = header.path() else { continue };
                let session = zbus::Proxy::new(&connection, LOGIN, path, SESSION).await?;
                let (owner, _): (u32, OwnedObjectPath) = session.get_property("User").await?;
                if owner != me {
                    continue;
                }
                if word == "Lock" {
                    Signal::Lock
                } else {
                    Signal::Unlock
                }
            }
            _ => continue,
        };
        if signals.send(signal).is_err() {
            break;
        }
    }
    Ok(())
}

/// While this is held, sleep waits a few seconds for the lock screen.
async fn hold_sleep() -> Option<OwnedFd> {
    let held = async {
        zbus::Connection::system()
            .await?
            .call_method(
                Some(LOGIN),
                LOGIN_PATH,
                Some(MANAGER),
                "Inhibit",
                &("sleep", "Tivi", "Lock before sleep", "delay"),
            )
            .await?
            .body()
            .deserialize::<OwnedFd>()
    };
    held.await
        .inspect_err(|error| eprintln!("tivi idle: sleep will not wait for the lock: {error}"))
        .ok()
}

pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    let idle = config::idle();
    let (sender, mut signals) = unbounded_channel();
    let minutes = |minutes: u32| Duration::from_secs(u64::from(minutes) * 60);
    let mut waits = vec![(Wait::Away, AWAY)];
    if idle.lock_after > 0 {
        waits.push((Wait::Lock, minutes(idle.lock_after)));
    }
    if idle.sleep_after > 0 {
        waits.push((Wait::Sleep, minutes(idle.sleep_after)));
    }
    let seen = sender.clone();
    std::thread::spawn(move || {
        if let Err(error) = notice_idle(&waits, seen) {
            eprintln!("tivi idle: {error}");
        }
        // Niri is gone, or cannot tell; the service starts this again.
        std::process::exit(1);
    });
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let watching = async {
                loop {
                    if let Err(error) = watch(&sender).await {
                        eprintln!("tivi idle: {error}");
                    }
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            };
            tokio::select! {
                () = watching => {}
                () = act(&mut signals) => {}
            }
        });
    Ok(())
}

async fn act(signals: &mut tokio::sync::mpsc::UnboundedReceiver<Signal>) {
    let mut holding = hold_sleep().await;
    let mut away = false;
    let mut darken: Option<Instant> = None;
    let mut asleep_soon = false;
    let mut every = tokio::time::interval(Duration::from_secs(5));
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            signal = signals.recv() => match signal {
                None => return,
                Some(Signal::Lock) => start_lock().await,
                Some(Signal::Unlock) => {}
                Some(Signal::Sleeping) => {
                    start_lock().await;
                    // Letting go is what allows the laptop to sleep.
                    holding = None;
                }
                Some(Signal::Woke) => {
                    asleep_soon = false;
                    if holding.is_none() {
                        holding = hold_sleep().await;
                    }
                }
                Some(Signal::Idle(Wait::Away, idle)) => {
                    away = idle;
                    darken = idle.then(Instant::now);
                }
                Some(Signal::Idle(Wait::Lock, true)) => {
                    start_lock().await;
                    darken = Some(Instant::now() + PATIENCE);
                }
                Some(Signal::Idle(Wait::Sleep, idle)) => asleep_soon = idle,
                Some(Signal::Idle(Wait::Lock, false)) => {}
            },
            _ = every.tick(), if away || asleep_soon => {
                if darken.is_some_and(|at| at <= Instant::now()) && away && locked().await {
                    darken = None;
                    screens_off().await;
                }
                // Checked again and again, in case the charger comes out later.
                if asleep_soon && device::battery().is_some_and(|battery| battery.draining) {
                    asleep_soon = false;
                    if let Err(error) = device::power_action(device::PowerAction::Sleep).await {
                        eprintln!("tivi idle: could not sleep: {error}");
                    }
                }
            }
        }
    }
}

async fn start_lock() {
    if let Err(error) = lock().await {
        eprintln!("tivi idle: {error}");
    }
}

/// Niri turns them back on at the next key or movement.
async fn screens_off() {
    let _ = tokio::process::Command::new("niri")
        .args(["msg", "action", "power-off-monitors"])
        .stdin(Stdio::null())
        .status()
        .await;
}

struct Watcher(UnboundedSender<Signal>);

/// Runs until the connection to Niri ends. Videos that keep the screen on
/// also keep these from counting.
fn notice_idle(
    waits: &[(Wait, Duration)],
    signals: UnboundedSender<Signal>,
) -> Result<(), Box<dyn Error>> {
    let connection = Connection::connect_to_env()?;
    let (globals, mut queue) = registry_queue_init::<Watcher>(&connection)?;
    let handle = queue.handle();
    let notifier: ExtIdleNotifierV1 = globals.bind(&handle, 1..=1, ())?;
    let seat: wl_seat::WlSeat = globals.bind(&handle, 1..=1, ())?;
    let _notifications: Vec<_> = waits
        .iter()
        .map(|(wait, after)| {
            notifier.get_idle_notification(after.as_millis() as u32, &seat, &handle, *wait)
        })
        .collect();
    let mut watcher = Watcher(signals);
    loop {
        queue.blocking_dispatch(&mut watcher)?;
    }
}

impl Dispatch<ExtIdleNotificationV1, Wait> for Watcher {
    fn event(
        state: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        wait: &Wait,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let idle = matches!(event, ext_idle_notification_v1::Event::Idled);
        let _ = state.0.send(Signal::Idle(*wait, idle));
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Watcher {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for Watcher {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: <ExtIdleNotifierV1 as smithay_client_toolkit::reexports::client::Proxy>::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Watcher {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}
