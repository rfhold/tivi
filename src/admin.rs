//! `tivi admin`: asks for the password when an app wants administrator rights.
//! The agent stays small and starts a prompt of its own for each request.

use std::collections::HashMap;
use std::error::Error;
use std::ffi::{CStr, CString};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use iced::futures::StreamExt;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{Space, button, column, container, operation, row, text, text_input};
use iced::{Border, Center, Color, Element, Event, Fill, Subscription, Task, event};
use iced_layershell::reexport::{Anchor, KeyboardInteractivity, Layer};
use iced_layershell::settings::{LayerShellSettings, Settings};
use iced_layershell::to_layer_message;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::oneshot;
use zbus::{OwnedObjectPath, OwnedVariant, Variant};

use crate::{dots, ui};

const POLKIT: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY: &str = "/org/freedesktop/PolicyKit1/Authority";
const AGENT: &str = "/io/github/rfhold/Tivi/Admin";
const HELPER: &str = "/run/polkit/agent-helper.socket";
const ANSWER_TIME: Duration = Duration::from_secs(60);
const PASSWORD: &str = "password";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Request {
    message: String,
    action: String,
    user: String,
    cookie: String,
}

pub(crate) fn run() -> Result<(), Box<dyn Error>> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(serve())
}

async fn serve() -> Result<(), Box<dyn Error>> {
    let connection = zbus::connection::Builder::system()
        .serve_at(AGENT, Agent::default())
        .build()
        .await?;
    let session = session_id(&connection).await?;
    let authority = zbus::Proxy::new(
        &connection,
        POLKIT,
        AUTHORITY,
        "org.freedesktop.PolicyKit1.Authority",
    )
    .await?;
    let mut owners = authority.receive_owner_changed().await?;
    register(&authority, &session).await?;
    println!("tivi admin: ready for session {session}");
    // A restarted polkit has forgotten its agents.
    while let Some(owner) = owners.next().await {
        if owner.is_some()
            && let Err(error) = register(&authority, &session).await
        {
            eprintln!("tivi admin: {error}");
        }
    }
    Err("the system bus went away".into())
}

async fn register(authority: &zbus::Proxy<'_>, session: &str) -> zbus::Result<()> {
    let subject = (
        "unix-session",
        HashMap::from([("session-id", Variant::from(session))]),
    );
    let locale = std::env::var("LANG").unwrap_or_else(|_| "C".into());
    let registered: zbus::Result<()> = authority
        .call("RegisterAuthenticationAgent", &(subject, locale, AGENT))
        .await;
    match registered {
        // The first owner is announced too, after this has registered.
        Err(zbus::Error::MethodError(_, Some(text), _)) if text.contains("already exists") => {
            Err(zbus::Error::Failure(format!(
                "another program already shows admin prompts: {text}"
            )))
        }
        result => result,
    }
}

/// The graphical session, which a user service does not belong to itself.
async fn session_id(connection: &zbus::Connection) -> zbus::Result<String> {
    // SAFETY: getuid cannot fail and touches no memory.
    let me = unsafe { libc::getuid() };
    let login = "org.freedesktop.login1";
    let path: OwnedObjectPath = connection
        .call_method(
            Some(login),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetUser",
            &(me,),
        )
        .await?
        .body()
        .deserialize()?;
    let user = zbus::Proxy::new(connection, login, path, "org.freedesktop.login1.User").await?;
    let (id, _): (String, OwnedObjectPath) = user.get_property("Display").await?;
    if id.is_empty() {
        return Err(zbus::Error::Failure("no graphical session yet".into()));
    }
    Ok(id)
}

#[derive(Default)]
struct Agent {
    /// One prompt at a time; the rest wait here.
    turn: tokio::sync::Mutex<()>,
    cancel: Mutex<HashMap<String, oneshot::Sender<()>>>,
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
enum Refusal {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
    Cancelled(String),
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl Agent {
    #[allow(clippy::too_many_arguments)]
    async fn begin_authentication(
        &self,
        action_id: String,
        message: String,
        _icon_name: String,
        _details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, OwnedVariant>)>,
    ) -> Result<(), Refusal> {
        let user = choose(&identities)
            .and_then(name)
            .ok_or_else(|| Refusal::Failed("Nobody here may allow this".into()))?;
        let (sender, cancelled) = oneshot::channel();
        self.cancel.lock().unwrap().insert(cookie.clone(), sender);
        let request = Request {
            message,
            action: action_id,
            user,
            cookie: cookie.clone(),
        };
        let asked = async {
            let _turn = self.turn.lock().await;
            ask(&request).await
        };
        let allowed = tokio::select! {
            allowed = asked => allowed,
            _ = cancelled => Ok(false),
        };
        self.cancel.lock().unwrap().remove(&cookie);
        match allowed {
            Ok(true) => Ok(()),
            Ok(false) => Err(Refusal::Cancelled("Not allowed".into())),
            Err(error) => {
                eprintln!("tivi admin: {error}");
                Err(Refusal::Failed(error))
            }
        }
    }

    fn cancel_authentication(&self, cookie: String) {
        if let Some(cancel) = self.cancel.lock().unwrap().remove(&cookie) {
            let _ = cancel.send(());
        }
    }
}

/// This person when they are an administrator, or else the first who is.
fn choose(identities: &[(String, HashMap<String, OwnedVariant>)]) -> Option<u32> {
    let users: Vec<u32> = identities
        .iter()
        .filter(|(kind, _)| kind == "unix-user")
        .filter_map(|(_, about)| u32::try_from(about.get("uid")?).ok())
        .collect();
    // SAFETY: getuid cannot fail and touches no memory.
    let me = unsafe { libc::getuid() };
    users
        .iter()
        .find(|user| **user == me)
        .or(users.first())
        .copied()
}

fn name(user: u32) -> Option<String> {
    // SAFETY: the entry is copied before anything else can replace it.
    unsafe {
        let entry = libc::getpwuid(user);
        (!entry.is_null()).then(|| {
            CStr::from_ptr((*entry).pw_name)
                .to_string_lossy()
                .into_owned()
        })
    }
}

/// Shows the prompt. The request goes through a pipe, since other programs
/// can read command lines.
async fn ask(request: &Request) -> Result<bool, String> {
    let shown = async {
        let mut prompt = tokio::process::Command::new(std::env::current_exe()?)
            .arg("admin-prompt")
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        if let Some(mut input) = prompt.stdin.take() {
            input.write_all(&serde_json::to_vec(request)?).await?;
        }
        prompt.wait().await
    };
    let status = shown.await.map_err(|error| error.to_string())?;
    Ok(status.success())
}

#[to_layer_message]
#[derive(Debug, Clone)]
enum Message {
    Type(String),
    Submit,
    Checked(Result<(), String>),
    Glint,
    Cancel,
}

struct Prompt {
    request: Request,
    password: String,
    checking: bool,
    problem: Option<String>,
    started: Instant,
}

/// Ends with success only once polkit's helper has accepted the password.
pub(crate) fn prompt() -> Result<(), Box<dyn Error>> {
    let request: Request = serde_json::from_reader(std::io::stdin())?;
    let start = move || {
        let prompt = Prompt {
            request: request.clone(),
            password: String::new(),
            checking: false,
            problem: None,
            started: Instant::now(),
        };
        (prompt, operation::focus(PASSWORD))
    };
    iced_layershell::application(
        start,
        || "tivi-admin".to_owned(),
        Prompt::update,
        Prompt::view,
    )
    .subscription(Prompt::subscription)
    .style(|_: &Prompt, _: &iced::Theme| iced::theme::Style {
        background_color: Color::TRANSPARENT,
        text_color: ui::TEXT,
    })
    .settings(Settings {
        layer_settings: LayerShellSettings {
            anchor: Anchor::Top | Anchor::Bottom | Anchor::Left | Anchor::Right,
            layer: Layer::Overlay,
            exclusive_zone: -1,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            ..Default::default()
        },
        ..Default::default()
    })
    .run()?;
    Err("the prompt closed".into())
}

fn input(event: Event, _: event::Status, _: iced::window::Id) -> Option<Message> {
    match event {
        Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) => match key.as_ref() {
            Key::Named(Named::Escape) => Some(Message::Cancel),
            _ => None,
        },
        _ => None,
    }
}

impl Prompt {
    fn subscription(&self) -> Subscription<Message> {
        let mut all = vec![event::listen_with(input)];
        if self.checking {
            all.push(iced::time::every(Duration::from_millis(40)).map(|_| Message::Glint));
        }
        Subscription::batch(all)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Cancel => std::process::exit(1),
            Message::Checked(Ok(())) => std::process::exit(0),
            Message::Checked(Err(problem)) => {
                self.checking = false;
                self.problem = Some(problem);
            }
            Message::Glint => {
                dots::set_glint(self.started.elapsed());
                return Task::none();
            }
            Message::Type(password) if !self.checking => {
                self.password = password;
                self.problem = None;
            }
            Message::Submit if !self.checking && !self.password.is_empty() => {
                self.checking = true;
                self.problem = None;
                self.started = Instant::now();
                let password = std::mem::take(&mut self.password);
                let request = self.request.clone();
                return Task::perform(
                    async move { answer(&request, &password).await },
                    Message::Checked,
                );
            }
            _ => {}
        }
        operation::focus(PASSWORD)
    }

    fn view(&self) -> Element<'_, Message> {
        let field = text_input("Password", &self.password)
            .id(PASSWORD)
            .secure(true)
            .on_input(Message::Type)
            .on_submit(Message::Submit)
            .size(18)
            .padding([11, 14])
            .style(|_, _| text_input::Style {
                background: Color::from_rgba(1.0, 1.0, 1.0, 0.05).into(),
                border: Border::default().rounded(9).width(1).color(ui::HAIRLINE),
                icon: ui::MUTED,
                placeholder: ui::INACTIVE,
                value: ui::FOCUS_TEXT,
                selection: Color::from_rgba8(179, 199, 230, 0.35),
            });
        let note: Element<_> = if self.checking {
            ui::activity()
        } else if let Some(problem) = &self.problem {
            text(problem).size(14).color(ui::FAILED).into()
        } else {
            text(format!("Password for {}", self.request.user))
                .size(14)
                .color(ui::MUTED)
                .into()
        };
        let choice = |label, message, focused| {
            button(text(label).size(16))
                .padding([9, 18])
                .on_press(message)
                .style(move |_, status| ui::control_style(focused, status))
        };
        let panel = container(
            column![
                text("Administrator access").size(22).color(ui::FOCUS_TEXT),
                text(ui::shorten(&self.request.message, 300)).size(16),
                text(&self.request.action).size(13).color(ui::INACTIVE),
                field,
                row![
                    container(note).width(Fill),
                    choice("Cancel", Message::Cancel, false),
                    choice("Allow", Message::Submit, true),
                ]
                .spacing(8)
                .align_y(Center),
            ]
            .spacing(16),
        )
        .width(520)
        .padding(26)
        .style(|_| ui::plate_style(16.0).background(ui::PANEL));
        container(column![panel, Space::new()])
            .center(Fill)
            .style(|_| {
                container::Style::default().background(Color::from_rgba(0.0, 0.0, 0.0, 0.55))
            })
            .into()
    }
}

/// Talks to polkit's own helper, which checks the password as root and tells
/// polkit. This process never learns more than yes or no.
async fn answer(request: &Request, password: &str) -> Result<(), String> {
    let broken = |error: String| {
        eprintln!("tivi admin: {error}");
        "Couldn’t check the password. Try again.".to_owned()
    };
    let talk = async {
        let stream = UnixStream::connect(HELPER)
            .await
            .map_err(|error| broken(format!("{HELPER}: {error}")))?;
        converse(stream, request, password)
            .await
            .map_err(|error| broken(error.to_string()))?
    };
    tokio::time::timeout(ANSWER_TIME, talk)
        .await
        .unwrap_or_else(|_| Err(broken("the helper timed out".into())))
}

async fn converse(
    stream: UnixStream,
    request: &Request,
    password: &str,
) -> std::io::Result<Result<(), String>> {
    // A line break would let a password answer more than its own question.
    if CString::new(password).is_err() || password.contains('\n') {
        return Ok(Err("That password isn’t right.".into()));
    }
    let mut stream = BufReader::new(stream);
    let opening = format!("{}\n{}\n", request.user, request.cookie);
    stream.write_all(opening.as_bytes()).await?;
    let mut said = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        if stream.read_line(&mut line).await? == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let line = line.trim_end();
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "PAM_PROMPT_ECHO_OFF" => {
                stream.write_all(format!("{password}\n").as_bytes()).await?;
            }
            "PAM_PROMPT_ECHO_ON" => stream.write_all(b"\n").await?,
            "PAM_ERROR_MSG" | "PAM_TEXT_INFO" => said.push(rest.trim().to_owned()),
            "SUCCESS" => return Ok(Ok(())),
            "FAILURE" => {
                said.retain(|words| !words.is_empty());
                return Ok(Err(if said.is_empty() {
                    "That password isn’t right.".into()
                } else {
                    said.join(" ")
                }));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request() -> Request {
        Request {
            message: "m".into(),
            action: "a".into(),
            user: "someone".into(),
            cookie: "1-secret".into(),
        }
    }

    /// Plays polkit's helper with these lines, and returns what it was told.
    async fn helper(script: &'static [&'static str]) -> (Result<(), String>, String) {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let play = async move {
            let mut theirs = BufReader::new(theirs);
            let mut heard = String::new();
            theirs.read_line(&mut heard).await.unwrap();
            theirs.read_line(&mut heard).await.unwrap();
            for line in script {
                theirs
                    .write_all(format!("{line}\n").as_bytes())
                    .await
                    .unwrap();
                if line.starts_with("PAM_PROMPT") {
                    theirs.read_line(&mut heard).await.unwrap();
                }
            }
            heard
        };
        let request = request();
        let (answer, heard) = tokio::join!(converse(ours, &request, "pass word"), play);
        (answer.unwrap(), heard)
    }

    #[tokio::test]
    async fn the_helper_decides() {
        let (answer, heard) = helper(&["PAM_PROMPT_ECHO_OFF Password: ", "SUCCESS"]).await;
        assert_eq!(answer, Ok(()));
        assert_eq!(heard, "someone\n1-secret\npass word\n");
        let (answer, _) = helper(&["PAM_PROMPT_ECHO_OFF Password: ", "FAILURE"]).await;
        assert!(answer.is_err());
        let (answer, _) = helper(&["PAM_ERROR_MSG Locked for 9 minutes", "FAILURE"]).await;
        assert_eq!(answer, Err("Locked for 9 minutes".into()));
    }

    #[test]
    fn the_person_here_is_asked_first() {
        let me = unsafe { libc::getuid() };
        let user = |uid: u32| {
            let uid = OwnedVariant::from(uid);
            (
                "unix-user".to_owned(),
                HashMap::from([("uid".to_owned(), uid)]),
            )
        };
        assert_eq!(choose(&[user(0), user(me)]), Some(me));
        assert_eq!(choose(&[user(me + 1), user(me + 2)]), Some(me + 1));
        assert_eq!(choose(&[]), None);
    }
}
