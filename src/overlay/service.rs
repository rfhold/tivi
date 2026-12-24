use std::collections::HashMap;
use std::process::Stdio;
use std::sync::mpsc::Sender;
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process;
use tokio::sync::{mpsc::UnboundedReceiver, oneshot};
use zbus::Variant;
use zbus::connection::Builder;
use zbus::fdo::{self, RequestNameFlags};
use zbus::object_server::SignalEmitter;

use super::notices::Notice;
use super::scene::{Content, Rect, Tone};
use super::{Command, device};
use crate::config;

const SERVICE: &str = "io.github.rfhold.Tivi.Overlay";
const PATH: &str = "/io/github/rfhold/Tivi/Overlay";
const TEXT_LIMIT: usize = 400;
const LONGEST: u32 = 10 * 60 * 1000;
/// Two frames at the display's slowest rate, so a capture misses the overlay.
const SETTLE: Duration = Duration::from_millis(100);

struct Overlay(Sender<Command>);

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
}

const NOTICES: &str = "org.freedesktop.Notifications";
const NOTICES_PATH: &str = "/org/freedesktop/Notifications";

struct Notices {
    commands: Sender<Command>,
    last: u32,
}

/// The desktop notification protocol, as apps expect it.
#[zbus::interface(name = "org.freedesktop.Notifications")]
impl Notices {
    #[allow(clippy::too_many_arguments)]
    fn notify(
        &mut self,
        app_name: &str,
        replaces_id: u32,
        _app_icon: &str,
        summary: &str,
        body: &str,
        _actions: Vec<String>,
        hints: HashMap<String, Variant<'_>>,
        expire_timeout: i32,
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
        self.commands
            .send(Command::Notify(notice))
            .map_err(|_| fdo::Error::Failed("The overlay has stopped".into()))?;
        Ok(id)
    }

    fn close_notification(&self, id: u32) -> fdo::Result<()> {
        self.commands
            .send(Command::CloseNotice(id))
            .map_err(|_| fdo::Error::Failed("The overlay has stopped".into()))
    }

    fn get_capabilities(&self) -> Vec<&'static str> {
        vec!["body"]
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
                .send(Command::Level { percent, muted })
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
    let notices = Notices {
        commands: commands.clone(),
        last: 0,
    };
    let volume = commands.clone();
    let connection = runtime.block_on(async {
        let connection = Builder::session()
            .serve_at(PATH, Overlay(commands))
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
