use std::collections::{HashMap, VecDeque};
use std::process::Stdio;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process;
use tokio::sync::{mpsc::UnboundedReceiver, oneshot};
use zbus::Connection;
use zbus::Variant;
use zbus::connection::Builder;
use zbus::fdo::{self, RequestNameFlags};
use zbus::object_server::SignalEmitter;

use super::notices::Notice;
use super::scene::{Content, Rect, Tone};
use super::{Command, device};
use crate::config;

pub(crate) const SERVICE: &str = "io.github.rfhold.Tivi.Overlay";
pub(crate) const PATH: &str = "/io/github/rfhold/Tivi/Overlay";
const TEXT_LIMIT: usize = 400;
const LONGEST: u32 = 10 * 60 * 1000;
/// Two frames at the display's slowest rate, so a capture misses the overlay.
const SETTLE: Duration = Duration::from_millis(100);

const KEPT: usize = 50;
/// Reason numbers of the notification protocol.
const EXPIRED: u32 = 1;
const DISMISSED: u32 = 2;

/// A notification kept for the bar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, zbus::Type)]
pub(crate) struct Past {
    pub(crate) id: u32,
    pub(crate) app: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) urgent: bool,
    /// Its app can be asked to show what it is about.
    pub(crate) opens: bool,
    /// Seconds since 1970.
    pub(crate) at: u64,
}

#[derive(Default)]
struct History {
    quiet: bool,
    /// A panel is open where toasts would go.
    held: bool,
    /// Newest first.
    past: VecDeque<Past>,
}

impl History {
    fn add(&mut self, past: Past) {
        self.remove(past.id);
        self.past.push_front(past);
        self.past.truncate(KEPT);
    }

    fn remove(&mut self, id: u32) -> Option<Past> {
        let at = self.past.iter().position(|past| past.id == id)?;
        self.past.remove(at)
    }

    /// Whether its app must still hear about clicks.
    fn waits(&self, id: u32) -> bool {
        self.past.iter().any(|past| past.id == id && past.opens)
    }
}

type Shared = Arc<Mutex<History>>;

struct Overlay(Sender<Command>, Shared);

impl Overlay {
    fn send(&self, command: Command) -> fdo::Result<()> {
        self.0
            .send(command)
            .map_err(|_| fdo::Error::Failed("The overlay has stopped".into()))
    }

    fn note(&self, content: Content, milliseconds: u32) -> fdo::Result<()> {
        self.send(Command::Show(content, lifetime(milliseconds)?))
    }
}

fn lifetime(milliseconds: u32) -> fdo::Result<Duration> {
    if !(500..=LONGEST).contains(&milliseconds) {
        return Err(fdo::Error::InvalidArgs(format!(
            "Show it for 500 to {LONGEST} ms"
        )));
    }
    Ok(Duration::from_millis(milliseconds.into()))
}

fn words(text: &str) -> String {
    let mut words: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|letter| !letter.is_control())
        .collect();
    if let Some((end, _)) = words.char_indices().nth(TEXT_LIMIT) {
        words.truncate(end);
        words.push('…');
    }
    words
}

/// Positions are physical pixels, as in a screen capture.
#[zbus::interface(name = "io.github.rfhold.Tivi.Overlay")]
impl Overlay {
    fn status(&self, kind: &str, text: &str, milliseconds: u32) -> fdo::Result<()> {
        let (tone, pill) = match kind {
            "listening" => (Tone::You, false),
            "heard" => (Tone::You, true),
            "agent" => (Tone::Agent, true),
            "failed" => (Tone::Failed, true),
            _ => return Err(fdo::Error::InvalidArgs("Unknown status".into())),
        };
        let text = words(text);
        self.note(
            Content::Status {
                tone,
                pill,
                low: false,
                text,
            },
            milliseconds,
        )
    }

    fn highlight(
        &self,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        text: &str,
        milliseconds: u32,
    ) -> fdo::Result<()> {
        let [x, y, w, h] = [x, y, width, height].map(|part| part.min(16_384) as f32);
        let area = Rect { x, y, w, h };
        self.note(
            Content::Highlight {
                area,
                text: words(text),
            },
            milliseconds,
        )
    }

    fn point(&self, x: u32, y: u32, text: &str, milliseconds: u32) -> fdo::Result<()> {
        let tip = (x.min(16_384) as f32, y.min(16_384) as f32);
        self.note(
            Content::Point {
                tip,
                text: words(text),
            },
            milliseconds,
        )
    }

    /// A level from 0 to 100, for the brightness and microphone keys.
    fn level(&self, percent: u32, label: &str) -> fdo::Result<()> {
        self.send(Command::Level {
            percent: percent.min(100),
            label: words(label),
        })
    }

    /// Removes the highlight or arrow and keeps the status.
    fn clear_note(&self) -> fdo::Result<()> {
        self.send(Command::ClearNote)
    }

    fn clear(&self) -> fdo::Result<()> {
        self.send(Command::Clear)
    }

    /// Returns once the overlay is off screen; `Unhide` or a minute brings it back.
    async fn hide(&self) -> fdo::Result<()> {
        let (done, hidden) = oneshot::channel();
        self.send(Command::Hide(done))?;
        let was_visible = hidden
            .await
            .map_err(|_| fdo::Error::Failed("The overlay has stopped".into()))?;
        if was_visible {
            tokio::time::sleep(SETTLE).await;
        }
        Ok(())
    }

    fn unhide(&self) -> fdo::Result<()> {
        self.send(Command::Unhide)
    }

    /// Whether notifications stay quiet, and the past ones, newest first.
    fn history(&self) -> (bool, Vec<Past>) {
        let history = self.1.lock().unwrap();
        (history.quiet, history.past.iter().cloned().collect())
    }

    /// Keeps toasts that can wait out of the way of an open panel.
    fn hold(&self, held: bool) {
        self.1.lock().unwrap().held = held;
    }

    async fn set_quiet(
        &self,
        quiet: bool,
        #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.1.lock().unwrap().quiet = quiet;
        Ok(Self::history_changed(&emitter).await?)
    }

    async fn dismiss(
        &self,
        id: u32,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        self.forget(vec![id], connection).await
    }

    async fn dismiss_all(&self, #[zbus(connection)] connection: &Connection) -> fdo::Result<()> {
        let ids = self
            .1
            .lock()
            .unwrap()
            .past
            .iter()
            .map(|past| past.id)
            .collect();
        self.forget(ids, connection).await
    }

    /// Asks the app to show what a notification is about, and forgets it.
    async fn invoke(
        &self,
        id: u32,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        if self.1.lock().unwrap().waits(id) {
            let notices = SignalEmitter::new(connection, NOTICES_PATH)?;
            Notices::action_invoked(&notices, id, "default").await?;
        }
        self.forget(vec![id], connection).await
    }

    #[zbus(signal)]
    async fn history_changed(emitter: &SignalEmitter<'_>) -> zbus::Result<()>;
}

impl Overlay {
    async fn forget(&self, ids: Vec<u32>, connection: &Connection) -> fdo::Result<()> {
        let notices = SignalEmitter::new(connection, NOTICES_PATH)?;
        for id in ids {
            let past = self.1.lock().unwrap().remove(id);
            self.send(Command::CloseNotice(id))?;
            if past.is_some_and(|past| past.opens) {
                Notices::notification_closed(&notices, id, DISMISSED).await?;
            }
        }
        let emitter = SignalEmitter::new(connection, PATH)?;
        Ok(Self::history_changed(&emitter).await?)
    }
}

const NOTICES: &str = "org.freedesktop.Notifications";
const NOTICES_PATH: &str = "/org/freedesktop/Notifications";

struct Notices {
    commands: Sender<Command>,
    last: u32,
    /// Only kept when the bar can show it.
    history: Option<Shared>,
}

/// The desktop notification protocol, as apps expect it.
#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notices {
    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &mut self,
        app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        body: &str,
        actions: Vec<String>,
        hints: HashMap<String, Variant<'_>>,
        expire_timeout: i32,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<u32> {
        let id = if replaces_id == 0 {
            self.last = self.last.checked_add(1).unwrap_or(1);
            self.last
        } else {
            replaces_id
        };
        let urgent = matches!(hints.get("urgency"), Some(Variant::U8(2)));
        let mut title = words(summary);
        if title.is_empty() {
            title = words(app_name);
        }
        let notice = Notice {
            id,
            title,
            body: words(body),
            urgent,
            lifetime: notice_time(expire_timeout, urgent),
        };
        let mut quiet = false;
        if let Some(history) = &self.history {
            {
                let mut history = history.lock().unwrap();
                quiet = (history.quiet || history.held) && !urgent;
                if !matches!(hints.get("transient"), Some(Variant::Bool(true))) {
                    history.add(Past {
                        id,
                        app: words(app_name),
                        title: notice.title.clone(),
                        body: notice.body.clone(),
                        urgent,
                        opens: actions.iter().step_by(2).any(|action| action == "default"),
                        at: now(),
                    });
                }
            }
            let emitter = SignalEmitter::new(connection, PATH)?;
            Overlay::history_changed(&emitter).await?;
        }
        if !quiet {
            self.commands
                .send(Command::Notify(notice))
                .map_err(|_| fdo::Error::Failed("The overlay has stopped".into()))?;
        }
        Ok(id)
    }

    async fn close_notification(
        &self,
        id: u32,
        #[zbus(connection)] connection: &Connection,
    ) -> fdo::Result<()> {
        if let Some(history) = &self.history
            && history.lock().unwrap().remove(id).is_some()
        {
            let emitter = SignalEmitter::new(connection, PATH)?;
            Overlay::history_changed(&emitter).await?;
        }
        self.commands
            .send(Command::CloseNotice(id))
            .map_err(|_| fdo::Error::Failed("The overlay has stopped".into()))
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        if self.history.is_some() {
            vec!["body", "actions"]
        } else {
            vec!["body"]
        }
    }

    fn get_server_information(&self) -> (&'static str, &'static str, &'static str, &'static str) {
        ("tivi", "rfhold", env!("CARGO_PKG_VERSION"), "1.2")
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// Nobody can dismiss a notice from the couch, so each one leaves by itself.
fn notice_time(requested: i32, urgent: bool) -> Duration {
    let usual = if urgent { 8_000 } else { 4_000 };
    let milliseconds = u64::try_from(requested)
        .ok()
        .filter(|time| *time > 0)
        .unwrap_or(usual);
    Duration::from_millis(milliseconds.clamp(2_500, 10_000))
}

/// Shows the volume whenever it changes, whoever changed it.
async fn watch_volume(commands: Sender<Command>) {
    let mut last = None;
    loop {
        if let Err(error) = follow_volume(&commands, &mut last).await {
            eprintln!("tivi overlay: volume: {error}");
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

async fn follow_volume(
    commands: &Sender<Command>,
    last: &mut Option<(u32, bool)>,
) -> Result<(), String> {
    let mut events = process::Command::new("pactl")
        .arg("subscribe")
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|error| error.to_string())?;
    let output = events.stdout.take().ok_or("no events")?;
    let mut lines = BufReader::new(output).lines();
    *last = Some(device::read_volume().await?);
    while let Some(line) = lines.next_line().await.map_err(|error| error.to_string())? {
        if !line.contains("'change' on sink #") {
            continue;
        }
        let now = device::read_volume().await?;
        if last.replace(now) != Some(now) {
            let (percent, muted) = now;
            commands
                .send(Command::Level {
                    percent: if muted { 0 } else { percent },
                    label: if muted {
                        "Muted".into()
                    } else {
                        format!("{percent}%")
                    },
                })
                .map_err(|_| "the overlay has stopped")?;
        }
    }
    Err("pactl stopped".into())
}

pub(super) fn serve(
    commands: Sender<Command>,
    mut closings: UnboundedReceiver<(u32, u32)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let flags = config::flags();
    let history = Shared::default();
    let notices = Notices {
        commands: commands.clone(),
        last: 0,
        history: flags.bar.then(|| history.clone()),
    };
    let kept = history.clone();
    let volume = commands.clone();
    let connection = runtime.block_on(async {
        let connection = Builder::session()
            .serve_at(PATH, Overlay(commands, history))
            .serve_at(NOTICES_PATH, notices)
            .build()
            .await?;
        connection
            .request_name_with_flags(SERVICE, RequestNameFlags::DO_NOT_QUEUE)
            .await?;
        // The agent's messages still work if something else shows notifications.
        if flags.notifications
            && let Err(error) = connection
                .request_name_with_flags(NOTICES, RequestNameFlags::DO_NOT_QUEUE)
                .await
        {
            eprintln!("tivi overlay: notifications: {error}");
        }
        Ok::<_, zbus::Error>(connection)
    })?;
    std::thread::spawn(move || {
        runtime.block_on(async {
            if flags.volume_display {
                tokio::spawn(watch_volume(volume));
            }
            let emitter =
                SignalEmitter::new(&connection, NOTICES_PATH).map(SignalEmitter::into_owned);
            tokio::spawn(async move {
                let Ok(emitter) = emitter else { return };
                while let Some((id, reason)) = closings.recv().await {
                    // Its toast has gone, but it can still be opened from the bar.
                    if reason == EXPIRED && kept.lock().unwrap().waits(id) {
                        continue;
                    }
                    let _ = Notices::notification_closed(&emitter, id, reason).await;
                }
            });
            let mut messages = zbus::MessageStream::from(connection);
            while let Some(Ok(_)) = iced::futures::StreamExt::next(&mut messages).await {}
        });
        eprintln!("tivi overlay: lost the session bus");
        std::process::exit(1);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_one_bounded_paragraph() {
        assert_eq!(words(" Press\n OK\u{7} "), "Press OK");
        assert_eq!(words(&"é".repeat(900)).chars().count(), TEXT_LIMIT + 1);
    }

    #[test]
    fn history_is_bounded_newest_first_and_updates_in_place() {
        let past = |id: u32, title: &str| Past {
            id,
            app: String::new(),
            title: title.into(),
            body: String::new(),
            urgent: false,
            opens: id == 60,
            at: 0,
        };
        let mut history = History::default();
        for id in 1..=60 {
            history.add(past(id, "a"));
        }
        history.add(past(30, "b"));
        assert_eq!(history.past.len(), KEPT);
        assert_eq!((history.past[0].id, &*history.past[0].title), (30, "b"));
        assert!(history.waits(60) && !history.waits(30));
        assert!(history.remove(30).is_some() && history.remove(30).is_none());
    }

    #[test]
    fn notices_always_leave() {
        assert_eq!(notice_time(-1, false), Duration::from_secs(4));
        assert_eq!(notice_time(0, true), Duration::from_secs(8));
        assert_eq!(notice_time(i32::MAX, false), Duration::from_secs(10));
    }

    #[test]
    fn lifetimes_are_bounded() {
        assert!(lifetime(0).is_err());
        assert!(lifetime(8_000).is_ok());
        assert!(lifetime(u32::MAX).is_err());
    }
}
