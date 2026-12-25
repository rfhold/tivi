use std::cmp::Reverse;
use std::collections::HashSet;
use std::env;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Stdio, id};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::process::Command;
use tokio::sync::Mutex;
use tokio::time::timeout;

use crate::{config, mode};

const MAX_CATALOG_ENTRIES: usize = 16_384;
const MAX_CATALOG_DEPTH: usize = 8;
const MAX_DESKTOP_BYTES: u64 = 256 * 1024;
const MAX_WINDOWS_BYTES: u64 = 4 * 1024 * 1024;
const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(5);
const STARTUP_FOCUS_TIMEOUT: Duration = Duration::from_secs(8);
const STARTUP_FOCUS_INTERVAL: Duration = Duration::from_millis(100);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);
const CLOSE_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug, Clone, Default)]
pub(crate) struct Apps {
    /// False until the first look at what is installed.
    pub(crate) scanned: bool,
    pub(crate) registered: Vec<Registered>,
    pub(crate) running: Vec<String>,
    pub(crate) windows_error: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) struct Registered {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) icon: Option<String>,
    pub(crate) color: Option<[u8; 3]>,
    desktop_path: PathBuf,
}

#[cfg(test)]
impl Registered {
    pub(crate) fn fixture(id: &str) -> Self {
        Self {
            id: id.into(),
            name: id.into(),
            icon: None,
            color: None,
            desktop_path: PathBuf::from(id),
        }
    }
}

/// A window on the desktop, for the launcher.
#[derive(Debug, Clone)]
pub(crate) struct OpenWindow {
    pub(crate) id: u64,
    pub(crate) app_id: String,
    pub(crate) title: String,
    pub(crate) place: Place,
    /// Higher is more recent.
    pub(crate) recency: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Place {
    /// On the workspace in use.
    Here,
    Workspace(String),
    /// On another display.
    Elsewhere(String),
}

#[derive(Debug, Deserialize)]
struct Workspace {
    id: u64,
    idx: u8,
    name: Option<String>,
    output: Option<String>,
    is_focused: bool,
}

pub(crate) async fn installed() -> Vec<Registered> {
    tokio::task::spawn_blocking(|| listed(&current_application_dirs(), listing()))
        .await
        .unwrap_or_default()
}

/// Open windows, the last one used before the current one first.
pub(crate) async fn open() -> Result<Vec<OpenWindow>, String> {
    let workspaces = async {
        let mut command = niri()?;
        command.arg("workspaces");
        read_json::<Vec<Workspace>>(command).await
    };
    let (windows, workspaces) = tokio::try_join!(windows(), workspaces)?;
    Ok(placed(windows, &workspaces))
}

fn placed(mut windows: Vec<Window>, workspaces: &[Workspace]) -> Vec<OpenWindow> {
    windows.sort_by(|a, b| {
        (&b.focus_timestamp, Reverse(b.id)).cmp(&(&a.focus_timestamp, Reverse(a.id)))
    });
    let here = workspaces.iter().find(|workspace| workspace.is_focused);
    let count = windows.len();
    let mut open: Vec<_> = windows
        .into_iter()
        .enumerate()
        .map(|(index, window)| {
            let workspace = workspaces
                .iter()
                .find(|workspace| Some(workspace.id) == window.workspace_id);
            let place = match (workspace, here) {
                (Some(there), Some(here)) if there.id == here.id => Place::Here,
                (Some(there), Some(here)) if there.output != here.output => {
                    Place::Elsewhere(there.output.clone().unwrap_or_default())
                }
                (Some(there), _) => {
                    Place::Workspace(there.name.clone().unwrap_or_else(|| there.idx.to_string()))
                }
                (None, _) => Place::Here,
            };
            let app_id = window.app_id.unwrap_or_default();
            OpenWindow {
                id: window.id,
                title: window
                    .title
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| app_id.clone()),
                app_id,
                place,
                recency: (count - index) as u64,
            }
        })
        .collect();
    if !open.is_empty() {
        // The one in use is the least useful to switch to.
        open.rotate_left(1);
    }
    open
}

pub(crate) async fn focus_window(id: u64) -> Result<(), String> {
    focus(id).await
}

pub(crate) async fn close_window(id: u64) -> Result<(), String> {
    LocalCommands.close(id).await
}

/// Moves a window to the workspace in use, on whichever display, and focuses it.
pub(crate) async fn bring_here(id: u64) -> Result<(), String> {
    let mut command = niri()?;
    command.arg("workspaces");
    let workspaces: Vec<Workspace> = read_json(command).await?;
    let here = workspaces
        .iter()
        .find(|workspace| workspace.is_focused)
        .ok_or("no workspace is focused")?;
    // The command line can only name workspaces on the window's own display.
    let request = serde_json::json!({ "Action": { "MoveWindowToWorkspace": {
        "window_id": id, "focus": false, "reference": { "Id": here.id },
    } } });
    ask(&request.to_string()).await?;
    focus(id).await
}

pub(crate) async fn ask(request: &str) -> Result<(), String> {
    let path = env::var_os("NIRI_SOCKET").ok_or("NIRI_SOCKET is not set")?;
    timeout(IPC_TIMEOUT, async {
        let mut socket = BufReader::new(UnixStream::connect(path).await?);
        socket.write_all(format!("{request}\n").as_bytes()).await?;
        let mut reply = String::new();
        socket.read_line(&mut reply).await?;
        Ok::<_, std::io::Error>(reply)
    })
    .await
    .map_err(|_| "Niri timed out".to_owned())?
    .map_err(|error| format!("Could not reach Niri: {error}"))
    .and_then(|reply| {
        reply
            .contains("\"Ok\"")
            .then_some(())
            .ok_or_else(|| format!("Niri refused: {}", reply.trim()))
    })
}

/// Opens one of Tivi's pages in a window.
pub(crate) async fn open_page(page: &'static str) -> Result<(), String> {
    spawn_tivi(&[page]).await
}

/// Niri starts it, so it outlives the caller.
pub(crate) async fn spawn_tivi(words: &[&str]) -> Result<(), String> {
    let tivi = mode::program().map_err(|error| error.to_string())?;
    let mut command = vec![tivi.to_str().ok_or("Tivi’s path is not text")?];
    command.extend(words);
    let request = serde_json::json!({ "Action": { "Spawn": { "command": command } } });
    ask(&request.to_string()).await
}

/// The layers Niri shows, as it describes them.
pub(crate) async fn layers() -> Result<String, String> {
    let mut command = niri()?;
    command.arg("layers");
    read_json::<serde_json::Value>(command)
        .await
        .map(|layers| layers.to_string())
}

pub(crate) async fn tivi_open() -> Result<bool, String> {
    let is_tivi = |window: &Window| window.app_id.as_deref() == Some("tivi");
    Ok(windows().await?.iter().any(is_tivi))
}

/// Asks every Tivi window to close. False if there was none.
pub(crate) async fn close_tivi() -> Result<bool, String> {
    let windows = windows().await?;
    let mut any = false;
    for window in windows
        .iter()
        .filter(|window| window.app_id.as_deref() == Some("tivi"))
    {
        any = true;
        // It may have closed since.
        let _ = close_window(window.id).await;
    }
    Ok(any)
}

/// Starts an app whether or not it is already open.
pub(crate) async fn start(app: Registered) -> Result<(), String> {
    validate_registration(&app).await?;
    launch(&app).await
}

#[derive(Debug, Deserialize)]
struct Window {
    id: u64,
    title: Option<String>,
    workspace_id: Option<u64>,
    app_id: Option<String>,
    pid: Option<i32>,
    is_focused: bool,
    focus_timestamp: Option<Timestamp>,
}

#[derive(Debug, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
struct Timestamp {
    secs: u64,
    nanos: u32,
}

pub(crate) async fn scan() -> Apps {
    let (registered, windows) = tokio::join!(
        tokio::task::spawn_blocking(|| listed(&current_application_dirs(), listing())),
        windows()
    );
    let registered = registered.unwrap_or_default();
    match windows {
        Ok(windows) => Apps {
            scanned: true,
            running: running_apps(&windows, &registered, id()),
            registered,
            windows_error: None,
        },
        Err(error) => Apps {
            scanned: true,
            registered,
            running: Vec::new(),
            windows_error: Some(error),
        },
    }
}

#[derive(Default)]
pub(crate) struct Focus(Arc<FocusState>);

#[derive(Default)]
struct FocusState {
    latest: AtomicU64,
    ipc: Mutex<()>,
}

pub(crate) struct FocusRequest {
    state: Arc<FocusState>,
    number: u64,
}

impl Focus {
    pub(crate) fn request(&self) -> FocusRequest {
        FocusRequest {
            state: Arc::clone(&self.0),
            number: self
                .0
                .latest
                .fetch_add(1, Ordering::Relaxed)
                .wrapping_add(1),
        }
    }
}

impl FocusRequest {
    fn is_current(&self) -> bool {
        self.state.latest.load(Ordering::Relaxed) == self.number
    }

    async fn focus(&self, commands: &mut impl AppCommands, id: u64) -> Result<(), String> {
        // Let a submitted IPC finish so a newer request is always sent after it.
        let _ipc = self.state.ipc.lock().await;
        if self.is_current() {
            commands.focus(id).await?;
        }
        Ok(())
    }
}

pub(crate) async fn launch_or_focus(
    app: Registered,
    allow_launch: bool,
    request: FocusRequest,
) -> Result<bool, String> {
    launch_or_focus_with(&mut LocalCommands, &app, allow_launch, &request).await
}

async fn launch_or_focus_with(
    commands: &mut impl AppCommands,
    app: &Registered,
    allow_launch: bool,
    request: &FocusRequest,
) -> Result<bool, String> {
    let current = commands.windows().await?;
    if let Some(id) = matching_window(&current, &app.id, id()) {
        request.focus(commands, id).await?;
        return Ok(false);
    }
    if !allow_launch {
        return Ok(false);
    }

    commands.validate(app).await?;
    if let Some(id) = matching_window(&commands.windows().await?, &app.id, id()) {
        request.focus(commands, id).await?;
        return Ok(false);
    }
    commands.launch(app).await?;
    focus_new_window(commands, &app.id, request).await;
    Ok(true)
}

pub(crate) async fn focus_home(request: FocusRequest) -> Result<(), String> {
    focus_home_with(&mut LocalCommands, id(), &request).await
}

async fn focus_home_with(
    commands: &mut impl AppCommands,
    own_pid: u32,
    request: &FocusRequest,
) -> Result<(), String> {
    if !request.is_current() {
        return Ok(());
    }
    let windows = commands.windows().await?;
    let window = windows
        .iter()
        .filter(|window| window.has_pid(own_pid))
        .max_by_key(|window| window.focus_priority())
        .ok_or_else(|| "Niri has no window for this Tivi process".to_owned())?;
    request.focus(commands, window.id).await
}

pub(crate) async fn close(app: Registered) -> Result<(), String> {
    close_matching_windows(&mut LocalCommands, &app.id, CLOSE_TIMEOUT).await
}

pub(crate) async fn relaunch(app: Registered, request: FocusRequest) -> Result<bool, String> {
    relaunch_with(&mut LocalCommands, &app, CLOSE_TIMEOUT, &request).await
}

async fn relaunch_with(
    commands: &mut impl AppCommands,
    app: &Registered,
    close_timeout: Duration,
    request: &FocusRequest,
) -> Result<bool, String> {
    commands.validate(app).await?;
    close_matching_windows(commands, &app.id, close_timeout).await?;
    commands.validate(app).await?;
    let current = commands.windows().await?;
    if let Some(window_id) = matching_window(&current, &app.id, id()) {
        request.focus(commands, window_id).await?;
        return Ok(false);
    }
    commands.launch(app).await?;
    focus_new_window(commands, &app.id, request).await;
    Ok(true)
}

async fn close_matching_windows(
    commands: &mut impl AppCommands,
    app_id: &str,
    close_timeout: Duration,
) -> Result<(), String> {
    let own_pid = id();
    let mut original = HashSet::new();
    let current = commands.windows().await?;
    timeout(close_timeout, async {
        for window in current
            .iter()
            .filter(|window| window.matches(app_id, own_pid))
        {
            if original.insert(window.id) {
                commands.close(window.id).await?;
            }
        }
        if original.is_empty() {
            return Ok(());
        }
        loop {
            let current = commands.windows().await?;
            if !current
                .iter()
                .any(|window| original.contains(&window.id) || window.matches(app_id, own_pid))
            {
                return Ok(());
            }
            tokio::time::sleep(CLOSE_INTERVAL).await;
        }
    })
    .await
    .map_err(|_| format!("Timed out waiting for windows for {app_id} to close"))?
}

trait AppCommands {
    async fn validate(&mut self, app: &Registered) -> Result<(), String>;
    async fn windows(&mut self) -> Result<Vec<Window>, String>;
    async fn close(&mut self, id: u64) -> Result<(), String>;
    async fn focus(&mut self, id: u64) -> Result<(), String>;
    async fn launch(&mut self, app: &Registered) -> Result<(), String>;
}

struct LocalCommands;

impl AppCommands for LocalCommands {
    async fn validate(&mut self, app: &Registered) -> Result<(), String> {
        validate_registration(app).await
    }

    async fn windows(&mut self) -> Result<Vec<Window>, String> {
        windows().await
    }

    async fn close(&mut self, id: u64) -> Result<(), String> {
        let mut command = niri()?;
        command.args(["action", "close-window", "--id", &id.to_string()]);
        run(command, "Niri close", IPC_TIMEOUT).await
    }

    async fn focus(&mut self, id: u64) -> Result<(), String> {
        focus(id).await
    }

    async fn launch(&mut self, app: &Registered) -> Result<(), String> {
        launch(app).await
    }
}

async fn validate_registration(app: &Registered) -> Result<(), String> {
    let app = app.clone();
    let valid = tokio::task::spawn_blocking(move || {
        is_registered(&app, &current_application_dirs(), listing())
    })
    .await
    .unwrap_or(false);
    if !valid {
        return Err("This desktop entry is no longer registered".to_owned());
    }
    Ok(())
}

fn is_registered(app: &Registered, dirs: &[PathBuf], listing: Listing) -> bool {
    listed(dirs, listing)
        .iter()
        .any(|entry| entry.id == app.id && entry.desktop_path == app.desktop_path)
}

async fn launch(app: &Registered) -> Result<(), String> {
    let mut command = Command::new("gio");
    command.arg("launch").arg(&app.desktop_path);
    run(command, "gio launch", LAUNCH_TIMEOUT).await
}

async fn focus_new_window(commands: &mut impl AppCommands, app_id: &str, request: &FocusRequest) {
    if config::flags().summoned {
        // Nothing fullscreen is in the way, so Niri focuses the window itself.
        return;
    }
    // Niri can open a window beside a fullscreen launcher without focusing it.
    let _ = timeout(STARTUP_FOCUS_TIMEOUT, async {
        while request.is_current() {
            if let Ok(current) = commands.windows().await {
                if !current
                    .iter()
                    .any(|window| window.is_focused && window.has_pid(id()))
                {
                    break;
                }
                if let Some(window_id) = matching_window(&current, app_id, id()) {
                    let _ = request.focus(commands, window_id).await;
                    break;
                }
            }
            tokio::time::sleep(STARTUP_FOCUS_INTERVAL).await;
        }
    })
    .await;
}

async fn focus(id: u64) -> Result<(), String> {
    let mut command = niri()?;
    command.args(["action", "focus-window", "--id", &id.to_string()]);
    run(command, "Niri focus", IPC_TIMEOUT).await
}

fn niri() -> Result<Command, String> {
    if env::var_os("NIRI_SOCKET").is_none_or(|socket| socket.is_empty()) {
        return Err("NIRI_SOCKET is not set".to_owned());
    }
    let mut command = Command::new("niri");
    command.args(["msg", "--json"]);
    Ok(command)
}

async fn windows() -> Result<Vec<Window>, String> {
    let mut command = niri()?;
    command.arg("windows");
    read_windows(command).await
}

async fn read_windows(command: Command) -> Result<Vec<Window>, String> {
    read_json(command).await
}

async fn read_json<T: serde::de::DeserializeOwned>(mut command: Command) -> Result<T, String> {
    let bytes = timeout(IPC_TIMEOUT, async {
        let mut child = command
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("Could not start Niri window query: {error}"))?;
        let mut bytes = Vec::new();
        child
            .stdout
            .take()
            .expect("Niri query stdout was piped")
            .take(MAX_WINDOWS_BYTES + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|error| format!("Could not read Niri windows: {error}"))?;
        if bytes.len() as u64 > MAX_WINDOWS_BYTES {
            return Err("Niri returned too much window data".to_owned());
        }
        let status = child
            .wait()
            .await
            .map_err(|error| format!("Could not wait for Niri window query: {error}"))?;
        if !status.success() {
            return Err(format!("Niri window query failed: {status}"));
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| "Niri window query timed out".to_owned())??;
    serde_json::from_slice(&bytes).map_err(|error| format!("Invalid Niri window data: {error}"))
}

async fn run(mut command: Command, label: &str, limit: Duration) -> Result<(), String> {
    let status = timeout(
        limit,
        command
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status(),
    )
    .await
    .map_err(|_| format!("{label} timed out"))?
    .map_err(|error| format!("Could not run {label}: {error}"))?;
    if !status.success() {
        return Err(format!("{label} failed: {status}"));
    }
    Ok(())
}

fn running_apps(windows: &[Window], registered: &[Registered], own_pid: u32) -> Vec<String> {
    let running: HashSet<_> = windows
        .iter()
        .filter(|window| !window.has_pid(own_pid))
        .filter_map(|window| window.app_id.as_deref())
        .collect();
    registered
        .iter()
        .filter(|app| running.contains(app.id.as_str()))
        .map(|app| app.id.clone())
        .collect()
}

fn matching_window(windows: &[Window], app_id: &str, own_pid: u32) -> Option<u64> {
    windows
        .iter()
        .filter(|window| window.matches(app_id, own_pid))
        .max_by_key(|window| window.focus_priority())
        .map(|window| window.id)
}

impl Window {
    fn focus_priority(&self) -> (bool, &Option<Timestamp>, Reverse<u64>) {
        (self.is_focused, &self.focus_timestamp, Reverse(self.id))
    }

    fn matches(&self, app_id: &str, own_pid: u32) -> bool {
        !self.has_pid(own_pid) && self.app_id.as_deref() == Some(app_id)
    }

    fn has_pid(&self, pid: u32) -> bool {
        self.pid.and_then(|value| u32::try_from(value).ok()) == Some(pid)
    }
}

fn current_application_dirs() -> Vec<PathBuf> {
    application_dirs(
        env::var_os("XDG_DATA_HOME").as_deref(),
        env::var_os("HOME").as_deref(),
        env::var_os("XDG_DATA_DIRS").as_deref(),
    )
}

fn application_dirs(
    data_home: Option<&OsStr>,
    home: Option<&OsStr>,
    data_dirs: Option<&OsStr>,
) -> Vec<PathBuf> {
    data_home
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .map(Path::to_path_buf)
        .or_else(|| {
            home.map(Path::new)
                .filter(|path| path.is_absolute())
                .map(|home| home.join(".local/share"))
        })
        .into_iter()
        .chain(env::split_paths(
            data_dirs
                .filter(|dirs| !dirs.is_empty())
                .unwrap_or_else(|| OsStr::new("/usr/local/share:/usr/share")),
        ))
        .filter(|path| path.is_absolute())
        .map(|path| path.join("applications"))
        .collect()
}

/// Which desktop entries to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Listing {
    /// Those with `X-Tivi-AppId`.
    Registered,
    /// Everything a desktop's app menu would show.
    Installed,
}

fn listing() -> Listing {
    if config::flags().all_apps {
        Listing::Installed
    } else {
        Listing::Registered
    }
}

/// An empty Home is no use, so with nothing registered it has everything.
fn listed(dirs: &[PathBuf], listing: Listing) -> Vec<Registered> {
    let apps = catalog(dirs, listing);
    if apps.is_empty() && listing == Listing::Registered {
        return catalog(dirs, Listing::Installed);
    }
    apps
}

fn catalog(dirs: &[PathBuf], listing: Listing) -> Vec<Registered> {
    let mut entries_left = MAX_CATALOG_ENTRIES;
    let mut seen_desktop_ids = HashSet::new();
    let mut seen_app_ids = HashSet::new();
    let mut registered = Vec::new();
    for dir in dirs {
        if entries_left == 0 {
            break;
        }
        let mut files = Vec::new();
        desktop_paths(dir, dir, 0, &mut entries_left, &mut files);
        files.sort_unstable();
        for (desktop_id, path) in files {
            if !seen_desktop_ids.insert(desktop_id.clone()) {
                continue;
            }
            let Some(mut app) = read_entry(path, listing) else {
                continue;
            };
            let mut new = seen_app_ids.insert(app.id.clone());
            if !new && listing == Listing::Installed {
                // Several entries can open windows of one app; list them all.
                app.id = desktop_id.trim_end_matches(".desktop").into();
                new = seen_app_ids.insert(app.id.clone());
            }
            if new {
                registered.push(app);
            }
        }
    }
    registered.sort_by_cached_key(|app| (app.name.to_lowercase(), app.id.clone()));
    registered
}

fn desktop_paths(
    root: &Path,
    dir: &Path,
    depth: usize,
    entries_left: &mut usize,
    output: &mut Vec<(String, PathBuf)>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let entries: Vec<_> = entries.take(*entries_left + 1).collect();
    if entries.len() > *entries_left {
        *entries_left = 0;
        return;
    }
    *entries_left -= entries.len();
    let mut entries: Vec<_> = entries.into_iter().flatten().collect();
    entries.sort_unstable_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if depth < MAX_CATALOG_DEPTH && *entries_left > 0 {
                desktop_paths(root, &path, depth + 1, entries_left, output);
            }
        } else if (kind.is_file() || kind.is_symlink())
            && path.extension() == Some(OsStr::new("desktop"))
            && let Ok(relative) = path.strip_prefix(root)
            && let Some(relative) = relative.to_str()
        {
            output.push((relative.replace('/', "-"), path));
        }
    }
}

fn read_entry(path: PathBuf, listing: Listing) -> Option<Registered> {
    let metadata = fs::metadata(&path).ok()?;
    if !metadata.is_file() || metadata.len() > MAX_DESKTOP_BYTES {
        return None;
    }
    let mut contents = String::new();
    File::open(&path)
        .ok()?
        .take(MAX_DESKTOP_BYTES + 1)
        .read_to_string(&mut contents)
        .ok()?;
    if contents.len() as u64 > MAX_DESKTOP_BYTES {
        return None;
    }
    parse_entry(&contents, path, listing)
}

fn parse_entry(contents: &str, desktop_path: PathBuf, listing: Listing) -> Option<Registered> {
    if contents.contains('\0') {
        return None;
    }
    let mut lines = contents
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'));
    if lines.next()? != "[Desktop Entry]" {
        return None;
    }
    let mut kind = None;
    let mut id = None;
    let mut name = None;
    let mut icon = None;
    let mut color = None;
    let mut hidden = None;
    let mut no_display = None;
    let mut exec = None;
    let mut activatable = None;
    let mut wm_class = None;
    let mut try_exec = None;
    let mut only_in = None;
    let mut not_in = None;
    for line in lines {
        if line.starts_with('[') {
            break;
        }
        let (key, value) = line.split_once('=')?;
        let field = match key.trim() {
            "Type" => &mut kind,
            "X-Tivi-AppId" => &mut id,
            "Name" => &mut name,
            "Icon" => &mut icon,
            "X-Tivi-Color" => &mut color,
            "Hidden" => &mut hidden,
            "NoDisplay" => &mut no_display,
            "Exec" => &mut exec,
            "DBusActivatable" => &mut activatable,
            "StartupWMClass" => &mut wm_class,
            "TryExec" => &mut try_exec,
            "OnlyShowIn" => &mut only_in,
            "NotShowIn" => &mut not_in,
            _ => continue,
        };
        if field.replace(value.trim()).is_some() {
            return None;
        }
    }
    if kind != Some("Application")
        || !matches!(hidden, None | Some("false"))
        || !matches!(no_display, None | Some("false"))
        || !matches!(activatable, None | Some("true" | "false"))
        || (activatable != Some("true") && exec.is_none_or(str::is_empty))
    {
        return None;
    }
    let id = match (id, listing) {
        (Some(id), _) => desktop_string(id)?,
        (None, Listing::Registered) => return None,
        (None, Listing::Installed) => {
            let here = |desktops: &str| desktops.split(';').any(|desktop| desktop == "niri");
            if only_in.is_some_and(|only| !here(only))
                || not_in.is_some_and(here)
                || try_exec.is_some_and(|program| !on_path(program))
            {
                return None;
            }
            match wm_class.and_then(desktop_string) {
                Some(class) if !class.trim().is_empty() => class,
                _ => desktop_path.file_stem()?.to_str()?.into(),
            }
        }
    };
    let name = desktop_string(name?)?;
    if id.trim().is_empty() || id.chars().any(char::is_control) || name.trim().is_empty() {
        return None;
    }
    Some(Registered {
        id,
        name,
        icon: icon
            .and_then(desktop_string)
            .filter(|icon| !icon.trim().is_empty()),
        color: color.and_then(parse_color),
        desktop_path,
    })
}

fn on_path(program: &str) -> bool {
    if program.contains('/') {
        return Path::new(program).is_file();
    }
    env::var_os("PATH").is_some_and(|dirs| {
        env::split_paths(&dirs).any(|dir| dir.is_absolute() && dir.join(program).is_file())
    })
}

fn parse_color(value: &str) -> Option<[u8; 3]> {
    let hex = value.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    let [_, red, green, blue] = u32::from_str_radix(hex, 16).ok()?.to_be_bytes();
    Some([red, green, blue])
}

fn desktop_string(value: &str) -> Option<String> {
    let mut chars = value.chars();
    let mut result = String::new();
    while let Some(character) = chars.next() {
        result.push(match character {
            '\\' => match chars.next()? {
                's' => ' ',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                '\\' => '\\',
                _ => return None,
            },
            character => character,
        });
    }
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn entry(app_id: &str) -> String {
        format!(
            "[Desktop Entry]\nType=Application\nName=Example\nExec=example\nX-Tivi-AppId={app_id}"
        )
    }

    fn app(app_id: &str) -> Registered {
        parse_entry(
            &entry(app_id),
            PathBuf::from("example.desktop"),
            Listing::Registered,
        )
        .unwrap()
    }

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let path = env::temp_dir().join(format!(
                "tivi-apps-{}-{}",
                id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, relative: &str, contents: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn xdg_dirs_honor_absolute_paths_and_defaults() {
        assert_eq!(
            application_dirs(
                Some(OsStr::new("relative")),
                Some(OsStr::new("/home/example")),
                Some(OsStr::new("/one:relative::/two"))
            ),
            [
                PathBuf::from("/home/example/.local/share/applications"),
                PathBuf::from("/one/applications"),
                PathBuf::from("/two/applications")
            ]
        );
        assert_eq!(
            application_dirs(Some(OsStr::new("/custom")), None, Some(OsStr::new(""))),
            [
                PathBuf::from("/custom/applications"),
                PathBuf::from("/usr/local/share/applications"),
                PathBuf::from("/usr/share/applications")
            ]
        );
    }

    #[test]
    fn catalog_honors_precedence_and_explicit_registration() {
        let fixture = Fixture::new();
        let entry = |name, app_id| {
            format!(
                "[Desktop Entry]\nType=Application\nName={name}\nExec=example\nX-Tivi-AppId={app_id}"
            )
        };
        fixture.write("user/example.desktop", &entry("Preferred", "Example"));
        fixture.write("system/example.desktop", &entry("Ignored", "Shadowed"));
        fixture.write("system/duplicate.desktop", &entry("Duplicate", "Example"));
        fixture.write("user/nested/hidden.desktop", "[Desktop Entry]\nHidden=true");
        fixture.write("system/nested-hidden.desktop", &entry("Hidden", "Hidden"));
        fixture.write(
            "user/unregistered.desktop",
            "[Desktop Entry]\nType=Application\nName=Not registered\nExec=example\n\
             [Desktop Action Example]\nX-Tivi-AppId=Ignored",
        );
        fixture.write(
            "system/unregistered.desktop",
            &entry("Shadowed opt-in", "Ignored"),
        );
        fixture.write(
            "system/no-display.desktop",
            &format!("{}\nNoDisplay=true", entry("Not displayed", "Ignored")),
        );
        fixture.write(
            "system/wrong-type.desktop",
            "[Desktop Entry]\nType=Link\nName=Link\nURL=https://example.com\nX-Tivi-AppId=Ignored",
        );
        fixture.write(
            "system/activation.desktop",
            "[Desktop Entry]\nType=Application\nName=A\\sName\nDBusActivatable=true\nX-Tivi-AppId=org.example.Activatable",
        );
        fixture.write(
            "system/no-exec.desktop",
            "[Desktop Entry]\nType=Application\nName=Invalid\nX-Tivi-AppId=Ignored",
        );
        fixture.write(
            "system/other-group-first.desktop",
            &format!("[Other Group]\n{}", entry("Invalid", "Ignored")),
        );

        let apps = catalog(
            &[fixture.0.join("user"), fixture.0.join("system")],
            Listing::Registered,
        );
        assert_eq!(
            apps.iter()
                .map(|app| (app.id.as_str(), app.name.as_str()))
                .collect::<Vec<_>>(),
            [
                ("org.example.Activatable", "A Name"),
                ("Example", "Preferred")
            ]
        );
        assert_eq!(apps[1].desktop_path, fixture.0.join("user/example.desktop"));
    }

    #[test]
    fn open_windows_start_with_the_one_used_before_this() {
        let windows: Vec<Window> = serde_json::from_str(
            r#"[
            {"id":1,"title":"old","app_id":"a","pid":1,"workspace_id":10,"is_focused":false,"focus_timestamp":{"secs":1,"nanos":0}},
            {"id":2,"title":"now","app_id":"b","pid":1,"workspace_id":10,"is_focused":true,"focus_timestamp":{"secs":9,"nanos":0}},
            {"id":3,"title":" ","app_id":"c","pid":1,"workspace_id":11,"is_focused":false,"focus_timestamp":{"secs":5,"nanos":0}},
            {"id":4,"title":"tv","app_id":"d","pid":1,"workspace_id":12,"is_focused":false,"focus_timestamp":null}
        ]"#,
        )
        .unwrap();
        let workspaces: Vec<Workspace> = serde_json::from_str(
            r#"[
            {"id":10,"idx":1,"name":null,"output":"eDP-1","is_focused":true},
            {"id":11,"idx":2,"name":null,"output":"eDP-1","is_focused":false},
            {"id":12,"idx":1,"name":"tv","output":"DP-7","is_focused":false}
        ]"#,
        )
        .unwrap();
        let open = placed(windows, &workspaces);
        let ids: Vec<_> = open.iter().map(|window| window.id).collect();
        assert_eq!(ids, [3, 1, 4, 2]);
        assert_eq!(open[0].title, "c");
        assert_eq!(open[0].place, Place::Workspace("2".into()));
        assert_eq!(open[1].place, Place::Here);
        assert_eq!(open[2].place, Place::Elsewhere("DP-7".into()));
        assert_eq!(
            open.iter().max_by_key(|window| window.recency).unwrap().id,
            2
        );
    }

    #[test]
    fn installed_apps_need_no_registration() {
        let fixture = Fixture::new();
        let write = |file: &str, more: &str| {
            fixture.write(
                file,
                &format!("[Desktop Entry]\nType=Application\nName={file}\nExec=x\n{more}"),
            );
        };
        write("a.desktop", "");
        write("b.desktop", "StartupWMClass=Office");
        write("c.desktop", "StartupWMClass=Office");
        write("d.desktop", "X-Tivi-AppId=own\nStartupWMClass=other");
        write("hidden.desktop", "NoDisplay=true");
        write("kde.desktop", "OnlyShowIn=KDE;");
        write("not-here.desktop", "NotShowIn=GNOME;niri;");
        write("gone.desktop", "TryExec=/nowhere/at/all");
        let ids: Vec<_> = catalog(std::slice::from_ref(&fixture.0), Listing::Installed)
            .into_iter()
            .map(|app| app.id)
            .collect();
        assert_eq!(ids, ["a", "Office", "c", "own"]);
        assert_eq!(
            catalog(std::slice::from_ref(&fixture.0), Listing::Registered).len(),
            1
        );
    }

    #[test]
    fn registration_revalidation_requires_the_original_id_and_catalog_path() {
        let fixture = Fixture::new();
        let dirs = [fixture.0.join("user"), fixture.0.join("system")];
        fixture.write("system/example.desktop", &entry("example"));
        let registered = catalog(&dirs, Listing::Registered).pop().unwrap();
        assert!(is_registered(&registered, &dirs, Listing::Registered));

        fixture.write("user/example.desktop", &entry("example"));
        assert!(!is_registered(&registered, &dirs, Listing::Registered));

        fixture.write("system/example.desktop", &entry("different"));
        assert!(!is_registered(&registered, &dirs[1..], Listing::Registered));
    }

    #[test]
    fn desktop_app_art_metadata_is_optional_and_validated() {
        let registered = parse_entry(
            &format!(
                "{}\nIcon=/example/The\\sIcon.png\nX-Tivi-Color=#Aa11Ff",
                entry("example")
            ),
            PathBuf::new(),
            Listing::Registered,
        )
        .unwrap();
        assert_eq!(registered.icon.as_deref(), Some("/example/The Icon.png"));
        assert_eq!(registered.color, Some([170, 17, 255]));

        let registered = parse_entry(
            &format!("{}\nIcon=un\\known\nX-Tivi-Color=#12NaN3", entry("example")),
            PathBuf::new(),
            Listing::Registered,
        )
        .unwrap();
        assert_eq!(registered.icon, None);
        assert_eq!(registered.color, None);
        for invalid in ["#123", "#0000000", "0xfff0ff", "#+120FF", "#é1234"] {
            assert_eq!(parse_color(invalid), None);
        }
    }

    #[test]
    fn running_apps_match_registered_ids_once_and_ignore_own_pid() {
        let windows: Vec<Window> = serde_json::from_str(
            r#"[
                {"id":9,"app_id":"own-only","pid":42,"is_focused":true},
                {"id":4,"app_id":"Registered","pid":null,"is_focused":false},
                {"id":3,"app_id":"registered","pid":null,"is_focused":false},
                {"id":2,"app_id":"unregistered","pid":1,"is_focused":false},
                {"id":1,"app_id":"registered","pid":2,"is_focused":false},
                {"id":0,"app_id":null,"pid":2,"is_focused":false}
            ]"#,
        )
        .unwrap();
        assert_eq!(
            running_apps(&windows, &[app("own-only"), app("registered")], 42),
            ["registered"]
        );
    }

    #[test]
    fn window_match_prefers_focus_then_recency_then_lowest_id() {
        let mut windows: Vec<Window> = serde_json::from_str(
            r#"[
                {"id":1,"app_id":"same","pid":42,"is_focused":true},
                {"id":2,"app_id":"Same","is_focused":true},
                {"id":3,"app_id":"same","is_focused":true},
                {"id":4,"app_id":"same","is_focused":false,"focus_timestamp":{"secs":2,"nanos":5}},
                {"id":5,"app_id":"same","is_focused":false,"focus_timestamp":{"secs":2,"nanos":5}},
                {"id":6,"app_id":"same","is_focused":false,"focus_timestamp":{"secs":2,"nanos":4}},
                {"id":7,"app_id":"same","is_focused":false,"focus_timestamp":{"secs":1,"nanos":20}}
            ]"#,
        )
        .unwrap();
        assert_eq!(matching_window(&windows, "same", 42), Some(3));
        windows[2].is_focused = false;
        assert_eq!(matching_window(&windows, "same", 42), Some(4));
        assert_eq!(matching_window(&windows, "missing", 42), None);
    }

    #[derive(Default)]
    struct MockCommands {
        validation: VecDeque<Result<(), String>>,
        queries: VecDeque<Result<Vec<Window>, String>>,
        refused: Option<u64>,
        actions: Vec<String>,
        launch_gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
        focus_gate: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    }

    impl AppCommands for MockCommands {
        async fn validate(&mut self, _: &Registered) -> Result<(), String> {
            self.validation.pop_front().unwrap_or(Ok(()))
        }

        async fn windows(&mut self) -> Result<Vec<Window>, String> {
            self.queries.pop_front().unwrap()
        }

        async fn close(&mut self, id: u64) -> Result<(), String> {
            self.actions.push(format!("close:{id}"));
            if self.refused == Some(id) {
                return Err("close refused".into());
            }
            Ok(())
        }

        async fn focus(&mut self, id: u64) -> Result<(), String> {
            if let Some((entered, release)) = self.focus_gate.take() {
                entered.notify_one();
                release.notified().await;
            }
            self.actions.push(format!("focus:{id}"));
            Ok(())
        }

        async fn launch(&mut self, _: &Registered) -> Result<(), String> {
            self.actions.push("launch".into());
            if let Some((entered, release)) = self.launch_gate.take() {
                entered.notify_one();
                release.notified().await;
            }
            Ok(())
        }
    }

    fn window(id: u64, app_id: &str) -> Window {
        Window {
            id,
            title: None,
            workspace_id: None,
            app_id: Some(app_id.into()),
            pid: None,
            is_focused: false,
            focus_timestamp: None,
        }
    }

    #[tokio::test]
    async fn home_focus_only_targets_its_exact_process() {
        let mut other = window(1, "tivi");
        other.pid = Some(41);
        other.is_focused = true;
        let mut own = window(2, "not-an-app-id-match");
        own.pid = Some(42);
        let no_pid = window(3, "tivi");
        let mut commands = MockCommands {
            queries: [Ok(vec![other, no_pid, own]), Ok(vec![window(4, "tivi")])].into(),
            ..Default::default()
        };
        let focus = Focus::default();
        focus_home_with(&mut commands, 42, &focus.request())
            .await
            .unwrap();
        assert!(
            focus_home_with(&mut commands, 42, &focus.request())
                .await
                .is_err()
        );
        assert_eq!(commands.actions, ["focus:2"]);
    }

    #[tokio::test]
    async fn home_does_not_cancel_slow_launch_or_focus_the_app_when_it_finishes() {
        let focus = Focus::default();
        let request = focus.request();
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let mut launcher = window(2, "tivi");
        launcher.pid = Some(i32::try_from(id()).unwrap());
        launcher.is_focused = true;
        let mut home = MockCommands {
            queries: [Ok(vec![launcher])].into(),
            ..Default::default()
        };
        let mut commands = MockCommands {
            launch_gate: Some((Arc::clone(&entered), Arc::clone(&release))),
            queries: [Ok(vec![]), Ok(vec![])].into(),
            ..Default::default()
        };
        let app = app("example");
        let (started, ()) = tokio::join!(
            launch_or_focus_with(&mut commands, &app, true, &request),
            async {
                entered.notified().await;
                focus_home_with(&mut home, id(), &focus.request())
                    .await
                    .unwrap();
                release.notify_one();
            }
        );
        assert_eq!(started, Ok(true));
        assert_eq!(commands.actions, ["launch"]);
        assert_eq!(home.actions, ["focus:2"]);
    }

    #[tokio::test]
    async fn home_follows_an_already_submitted_app_focus() {
        let focus = Focus::default();
        let request = focus.request();
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let mut commands = MockCommands {
            focus_gate: Some((Arc::clone(&entered), Arc::clone(&release))),
            queries: [Ok(vec![window(1, "example")])].into(),
            ..Default::default()
        };
        let mut launcher = window(2, "tivi");
        launcher.pid = Some(i32::try_from(id()).unwrap());
        launcher.is_focused = true;
        let mut home = MockCommands {
            queries: [Ok(vec![launcher])].into(),
            ..Default::default()
        };
        let app = app("example");
        let (started, ()) = tokio::join!(
            launch_or_focus_with(&mut commands, &app, true, &request),
            async {
                entered.notified().await;
                let home_request = focus.request();
                let mut home_focus =
                    std::pin::pin!(focus_home_with(&mut home, id(), &home_request));
                assert!(iced::futures::poll!(&mut home_focus).is_pending());
                release.notify_one();
                home_focus.await.unwrap();
            }
        );
        assert_eq!(started, Ok(false));
        assert_eq!(commands.actions, ["focus:1"]);
        assert_eq!(home.actions, ["focus:2"]);
    }

    #[tokio::test]
    async fn older_explicit_focus_branches_cannot_take_focus_back() {
        let focus = Focus::default();
        let old_request = focus.request();
        let _home_request = focus.request();
        let app = app("example");
        for queries in [
            [Ok(vec![window(1, "example")])].into_iter().collect(),
            [Ok(vec![]), Ok(vec![window(1, "example")])].into(),
        ] {
            let mut commands = MockCommands {
                queries,
                ..Default::default()
            };
            assert_eq!(
                launch_or_focus_with(&mut commands, &app, true, &old_request).await,
                Ok(false)
            );
            assert!(commands.actions.is_empty());
            assert!(commands.queries.is_empty());
        }
        let mut commands = MockCommands {
            queries: [Ok(vec![]), Ok(vec![window(1, "example")])].into(),
            ..Default::default()
        };
        assert_eq!(
            relaunch_with(&mut commands, &app, CLOSE_TIMEOUT, &old_request).await,
            Ok(false)
        );
        assert!(commands.actions.is_empty());
        assert!(commands.queries.is_empty());
    }

    #[tokio::test]
    async fn close_targets_every_matching_window_and_nothing_else() {
        let mut own = window(5, "example");
        own.pid = Some(i32::try_from(id()).unwrap());
        let mut commands = MockCommands {
            queries: [
                Ok(vec![
                    window(1, "example"),
                    window(1, "example"),
                    window(2, "example"),
                    window(3, "unrelated"),
                    window(4, "Example"),
                    own,
                ]),
                Ok(vec![window(3, "unrelated")]),
            ]
            .into(),
            ..Default::default()
        };
        close_matching_windows(&mut commands, "example", CLOSE_TIMEOUT)
            .await
            .unwrap();
        assert_eq!(commands.actions, ["close:1", "close:2"]);
    }

    #[tokio::test]
    async fn relaunch_waits_for_all_matches_then_launches_or_focuses_a_post_wait_match() {
        let request = Focus::default().request();
        for replacement in [false, true] {
            let mut commands = MockCommands {
                queries: [
                    Ok(vec![window(1, "example"), window(2, "example")]),
                    Ok(vec![window(2, "renamed"), window(3, "example")]),
                    Ok(vec![window(3, "example")]),
                    Ok(vec![]),
                    Ok(if replacement {
                        vec![window(4, "example")]
                    } else {
                        vec![]
                    }),
                ]
                .into(),
                ..Default::default()
            };
            if !replacement {
                commands.queries.push_back(Ok(vec![]));
            }
            assert_eq!(
                relaunch_with(&mut commands, &app("example"), CLOSE_TIMEOUT, &request)
                    .await
                    .unwrap(),
                !replacement
            );
            assert_eq!(
                commands.actions,
                [
                    "close:1",
                    "close:2",
                    if replacement { "focus:4" } else { "launch" }
                ]
            );
        }
    }

    #[tokio::test]
    async fn relaunch_aborts_without_launching_after_failed_ipc() {
        for failure_at in 0..3 {
            let mut queries = [Ok(vec![window(1, "example")]), Ok(vec![]), Ok(vec![])];
            queries[failure_at] = Err("window query failed".into());
            let mut commands = MockCommands {
                queries: queries.into(),
                ..Default::default()
            };
            assert_eq!(
                relaunch_with(
                    &mut commands,
                    &app("example"),
                    CLOSE_TIMEOUT,
                    &Focus::default().request()
                )
                .await,
                Err("window query failed".into())
            );
            assert_eq!(
                &commands.actions,
                &["close:1"][..usize::from(failure_at > 0)]
            );
        }
    }

    #[tokio::test]
    async fn relaunch_aborts_when_close_is_refused_or_the_window_remains() {
        let mut refused = MockCommands {
            queries: [Ok(vec![window(1, "example")])].into(),
            refused: Some(1),
            ..Default::default()
        };
        assert_eq!(
            relaunch_with(
                &mut refused,
                &app("example"),
                CLOSE_TIMEOUT,
                &Focus::default().request()
            )
            .await,
            Err("close refused".into())
        );
        assert_eq!(refused.actions, ["close:1"]);

        let mut remaining = MockCommands {
            queries: [
                Ok(vec![window(1, "example")]),
                Ok(vec![window(1, "example")]),
            ]
            .into(),
            ..Default::default()
        };
        let error = relaunch_with(
            &mut remaining,
            &app("example"),
            Duration::from_millis(10),
            &Focus::default().request(),
        )
        .await
        .unwrap_err();
        assert!(error.contains("Timed out"));
        assert_eq!(remaining.actions, ["close:1"]);
    }

    #[tokio::test]
    async fn relaunch_times_out_if_a_replacement_remains_without_closing_it() {
        let mut commands = MockCommands {
            queries: [
                Ok(vec![window(1, "example")]),
                Ok(vec![window(2, "example")]),
            ]
            .into(),
            ..Default::default()
        };
        let error = relaunch_with(
            &mut commands,
            &app("example"),
            Duration::from_millis(10),
            &Focus::default().request(),
        )
        .await
        .unwrap_err();
        assert!(error.contains("Timed out"));
        assert!(commands.queries.is_empty());
        assert_eq!(commands.actions, ["close:1"]);
    }

    #[tokio::test]
    async fn relaunch_aborts_if_registration_is_removed_before_close_or_launch() {
        for failure_at in 0..2 {
            let mut validation = [Ok(()), Ok(())];
            validation[failure_at] = Err("no longer registered".into());
            let mut commands = MockCommands {
                validation: validation.into(),
                queries: [Ok(vec![window(1, "example")]), Ok(vec![])].into(),
                ..Default::default()
            };
            assert_eq!(
                relaunch_with(
                    &mut commands,
                    &app("example"),
                    CLOSE_TIMEOUT,
                    &Focus::default().request()
                )
                .await,
                Err("no longer registered".into())
            );
            assert_eq!(&commands.actions, &["close:1"][..failure_at]);
        }
    }

    #[tokio::test]
    async fn window_query_distinguishes_empty_results_from_failures() {
        let mut empty = Command::new("printf");
        empty.arg("[]");
        assert!(read_windows(empty).await.unwrap().is_empty());

        let mut invalid = Command::new("printf");
        invalid.arg("not JSON");
        assert!(
            read_windows(invalid)
                .await
                .unwrap_err()
                .contains("Invalid Niri window data")
        );
        assert!(
            read_windows(Command::new("false"))
                .await
                .unwrap_err()
                .contains("query failed")
        );
    }
}
