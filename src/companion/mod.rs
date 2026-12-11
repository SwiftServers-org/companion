//! The main window: sign-in, the sidebar (server switcher, file tree, who's online) and the
//! editor with its tab bar and status bar. Layout follows the panel's Files page.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    AnyElement, Context, Entity, ExternalPaths, FocusHandle, Focusable, Image, ImageFormat,
    IntoElement, MouseButton, Pixels, Point, SharedString, StyledText, Subscription, Task,
    UniformListScrollHandle, Window, actions, anchored, deferred, div, img, prelude::*, px, rgb,
    uniform_list,
};
use regex::Regex;
use serde_json::{Value, json};

use crate::api::{self, Api, FileEntry, PendingSignIn, ServerInfo, SignInState};
use crate::config::{self, Config};
use crate::console::{self, Console};
use crate::editor::{Ai, Editor};
use crate::field::{Field, FieldEvent};
use crate::live::{self, COLOURS, DocStatus, Incoming, LiveDoc, Person, Socket, normalize_path};
use crate::mcp;
use crate::reload::{self, Outcome, Severity};
use crate::ui;
use crate::update;

mod console_pane;
mod file_actions;
mod server_console;
mod skript_reload;

use crate::api::{Power, QueuedStart};
use server_console::{Sample, ServerState, Usage};

/// What the main area shows.
#[derive(Clone, Copy, PartialEq)]
enum View {
    Console,
    Files,
    Settings,
}

actions!(
    companion,
    [
        Save,
        SignOut,
        CloseFile,
        CheckForUpdates,
        ReloadScript,
        ToggleConsole,
        NewFile,
        NewFolder,
        ShowConsole
    ]
);

/// How often to look for a new release while the app stays open.
const UPDATE_EVERY: std::time::Duration = std::time::Duration::from_secs(4 * 60 * 60);

enum UpdateState {
    Idle,
    /// `manual`: the user asked, so say something even if there's nothing new.
    Checking {
        manual: bool,
    },
    Downloading(String),
    Ready(update::Staged),
    /// A newer version exists but this copy can't replace itself.
    Manual {
        version: String,
        page: String,
    },
    UpToDate,
    CheckFailed,
}

enum Conn {
    Connecting,
    Live,
    Offline,
    Denied,
}

enum ConsoleConn {
    Connecting,
    Connected,
    /// `Some` when it won't reconnect by itself.
    Closed(Option<String>),
}

enum ReloadRun {
    Saving,
    Reloading,
    Done(Outcome),
    Unanswered(String),
}

/// A reload waiting for Skript's answer on the console.
struct Watch {
    id: u64,
    path: String,
    name: String,
    collector: reload::Collector,
    sent: bool,
}

#[derive(Clone, PartialEq)]
enum TreeEdit {
    NewFile { dir: String },
    NewFolder { dir: String },
    Rename { path: String },
}

struct RowMenu {
    path: String,
    is_file: bool,
    at: Point<Pixels>,
}

/// Wings' answer when the server has no `sk` command.
static UNKNOWN_COMMAND: LazyLock<Regex> =
    LazyLock::new(|| Regex::new("Unknown or incomplete command|Unknown command").expect("valid"));
const RELOAD_TIMEOUT: Duration = Duration::from_secs(25);
const CONSOLE_HEIGHT: f32 = 240.;

struct SignIn {
    panel: String,
    pending: Option<PendingSignIn>,
    error: Option<String>,
    busy: bool,
    /// Bumped on each attempt so polling from an older attempt stops.
    attempt: u64,
}

#[derive(Default)]
struct DirState {
    entries: Vec<FileEntry>,
    loading: bool,
    error: Option<String>,
}

pub struct Companion {
    focus: FocusHandle,
    sign_in: Option<SignIn>,
    api: Option<Api>,
    servers: Vec<ServerInfo>,
    servers_error: Option<String>,
    servers_loading: bool,
    server: Option<ServerInfo>,
    switcher_open: bool,
    switcher_closed_at: Option<std::time::Instant>,
    socket: Option<Socket>,
    _pump: Option<Task<()>>,
    conn: Conn,
    you: Option<Person>,
    people: Vec<Person>,
    dirs: HashMap<String, DirState>,
    expanded: HashSet<String>,
    heads: HashMap<String, Option<Arc<Image>>>,
    editor: Entity<Editor>,
    next_doc: u32,
    saving: bool,
    notice: Option<String>,
    /// `None` until the user has answered the AI prompt.
    ai_choice: Option<bool>,
    /// The page the gear came from, so a second click goes back to it.
    settings_return: View,
    /// Set for a moment after the MCP address is copied.
    settings_copied: bool,
    /// `None` until the user has turned the MCP server on or off.
    mcp_on: Option<bool>,
    mcp_server: Option<mcp::Local>,
    mcp_error: Option<String>,
    update: UpdateState,
    _updates: Option<Task<()>>,
    console: Option<Console>,
    _console_pump: Option<Task<()>>,
    console_conn: ConsoleConn,
    console_lines: VecDeque<String>,
    console_open: bool,
    console_field: Entity<Field>,
    console_scroll: UniformListScrollHandle,
    console_notice: Option<String>,
    view: View,
    /// Wings' power state; `None` until it or the panel has said.
    server_state: Option<ServerState>,
    usage: Option<Usage>,
    samples: VecDeque<Sample>,
    pending_power: Option<Power>,
    /// When Force stop was clicked once; a second click within a few seconds sends it.
    kill_armed: Option<std::time::Instant>,
    power_notice: Option<String>,
    queued: Option<QueuedStart>,
    _queue_poll: Option<Task<()>>,
    console_filter: Entity<Field>,
    console_query: String,
    page_scroll: UniformListScrollHandle,
    history: Vec<String>,
    history_at: Option<usize>,
    reloads: HashMap<String, ReloadRun>,
    watch: Option<Watch>,
    next_watch: u64,
    report_open: bool,
    tree_edit: Option<TreeEdit>,
    tree_field: Entity<Field>,
    tree_error: Option<String>,
    row_menu: Option<RowMenu>,
    confirm_delete: Option<String>,
    /// Where New File and New Folder put things: the folder last clicked.
    target_dir: String,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for Companion {
    fn focus_handle(&self, _: &gpui::App) -> FocusHandle {
        self.focus.clone()
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn ago(at: i64) -> String {
    let seconds = ((now_ms() - at) / 1000).max(0);
    match seconds {
        0..=9 => "just now".into(),
        10..=59 => format!("{seconds}s ago"),
        60..=3599 => format!("{}m ago", seconds / 60),
        _ => format!("{}h ago", seconds / 3600),
    }
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn parent_of(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(slash) => path[..slash].to_owned(),
    }
}

fn count(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// What's wrong with a new file or folder name, if anything.
fn name_problem(name: &str) -> Option<&'static str> {
    if name.is_empty() {
        Some("Give it a name.")
    } else if name.contains('/') || name.contains('\\') {
        Some("Names can't contain slashes.")
    } else if name == "." || name == ".." {
        Some("That name isn't allowed.")
    } else {
        None
    }
}

/// The problems worth showing: Skript's note about a constant condition on an option is a
/// switch the script author meant.
fn visible(problems: &[reload::Problem]) -> Vec<&reload::Problem> {
    problems
        .iter()
        .filter(|problem| !reload::is_quiet_note(problem))
        .collect()
}

impl Companion {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Companion {
        let editor = cx.new(Editor::new);
        let console_field = cx.new(|cx| Field::new("Type a command", cx));
        let tree_field = cx.new(|cx| Field::new("Name", cx));
        let console_filter = cx.new(|cx| Field::new("Filter", cx));
        let subscriptions = vec![
            cx.subscribe_in(&console_field, window, |this, _, event, window, cx| {
                this.on_console_field(event, window, cx)
            }),
            cx.subscribe_in(&tree_field, window, |this, _, event, window, cx| {
                this.on_tree_field(event, window, cx)
            }),
            cx.subscribe(&console_filter, |this, _, event, cx| {
                this.on_console_filter(event, cx)
            }),
        ];
        let saved = config::load();
        let mut this = Companion {
            focus: cx.focus_handle(),
            sign_in: None,
            api: None,
            servers: Vec::new(),
            servers_error: None,
            servers_loading: false,
            server: None,
            switcher_open: false,
            switcher_closed_at: None,
            socket: None,
            _pump: None,
            conn: Conn::Connecting,
            you: None,
            people: Vec::new(),
            dirs: HashMap::new(),
            expanded: HashSet::new(),
            heads: HashMap::new(),
            editor,
            next_doc: 1,
            saving: false,
            notice: None,
            ai_choice: saved.as_ref().and_then(|saved| saved.ai_suggestions),
            settings_return: View::Files,
            settings_copied: false,
            mcp_on: saved.as_ref().map(|saved| saved.mcp_enabled),
            mcp_server: None,
            mcp_error: None,
            update: UpdateState::Idle,
            _updates: None,
            console: None,
            _console_pump: None,
            console_conn: ConsoleConn::Connecting,
            console_lines: VecDeque::new(),
            console_open: false,
            console_field,
            console_scroll: UniformListScrollHandle::new(),
            console_notice: None,
            view: View::Console,
            server_state: None,
            usage: None,
            samples: VecDeque::new(),
            pending_power: None,
            kill_armed: None,
            power_notice: None,
            queued: None,
            _queue_poll: None,
            console_filter,
            console_query: String::new(),
            page_scroll: UniformListScrollHandle::new(),
            history: Vec::new(),
            history_at: None,
            reloads: HashMap::new(),
            watch: None,
            next_watch: 1,
            report_open: false,
            tree_edit: None,
            tree_field,
            tree_error: None,
            row_menu: None,
            confirm_delete: None,
            target_dir: "/".into(),
            _subscriptions: subscriptions,
        };
        this.start_updates(cx);
        #[cfg(feature = "demo")]
        if crate::demo::wanted() {
            this.demo_seed(window, cx);
            return this;
        }
        if this.mcp_on == Some(true) {
            this.start_mcp();
        }
        match saved {
            Some(saved) if !saved.api_key.is_empty() => {
                this.api = Some(Api::new(&saved.panel_url, &saved.api_key));
                this.load_servers(cx);
            }
            _ => this.show_sign_in(None, window, cx),
        }
        this
    }

    fn show_sign_in(
        &mut self,
        error: Option<String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = std::env::var("SWIFT_PANEL_URL")
            .ok()
            .or_else(|| {
                config::load()
                    .map(|saved| saved.panel_url)
                    .filter(|url| !url.is_empty())
            })
            .unwrap_or_else(|| config::DEFAULT_PANEL.to_owned());
        self.sign_in = Some(SignIn {
            panel,
            pending: None,
            error,
            busy: false,
            attempt: 0,
        });
        cx.notify();
    }

    /// Opens the panel's sign-in page in the browser and polls until the user allows or refuses.
    fn start_sign_in(&mut self, cx: &mut Context<Self>) {
        let Some(form) = self.sign_in.as_mut() else {
            return;
        };
        if form.busy {
            return;
        }
        form.busy = true;
        form.error = None;
        form.pending = None;
        form.attempt += 1;
        let attempt = form.attempt;
        let panel = form.panel.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let base = panel.clone();
            let started = cx
                .background_spawn(async move { api::start_sign_in(&base) })
                .await;
            let pending = match started {
                Ok(pending) => pending,
                Err(error) => {
                    let _ = this.update(cx, |this, cx| {
                        if let Some(form) = this.sign_in.as_mut() {
                            form.busy = false;
                            form.error = Some(error.to_string());
                        }
                        cx.notify();
                    });
                    return;
                }
            };
            let url = pending.url.clone();
            let _ = this.update(cx, |this, cx| {
                if let Some(form) = this.sign_in.as_mut() {
                    form.busy = false;
                    form.pending = Some(pending.clone());
                }
                cx.open_url(&url);
                cx.notify();
            });
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(2))
                    .await;
                let still_waiting = this
                    .update(cx, |this, _| {
                        this.sign_in
                            .as_ref()
                            .is_some_and(|form| form.attempt == attempt && form.pending.is_some())
                    })
                    .unwrap_or(false);
                if !still_waiting {
                    return;
                }
                let (base, asking) = (panel.clone(), pending.clone());
                let state = cx
                    .background_spawn(async move { api::poll_sign_in(&base, &asking) })
                    .await;
                let done = this
                    .update(cx, |this, cx| {
                        let outcome = match state {
                            Ok(SignInState::Pending) | Err(_) => return false,
                            Ok(SignInState::Approved(key)) => {
                                let _ = config::save(&Config {
                                    panel_url: panel.clone(),
                                    api_key: key.clone(),
                                    ..config::load().unwrap_or_default()
                                });
                                this.api = Some(Api::new(&panel, &key));
                                this.sign_in = None;
                                this.load_servers(cx);
                                None
                            }
                            Ok(SignInState::Denied) => {
                                Some("You didn't allow the app. Try again whenever you like.")
                            }
                            Ok(SignInState::Expired) => Some("That sign-in expired. Start again."),
                        };
                        if let (Some(message), Some(form)) = (outcome, this.sign_in.as_mut()) {
                            form.pending = None;
                            form.error = Some(message.into());
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(true);
                if done {
                    return;
                }
            }
        })
        .detach();
    }

    fn cancel_sign_in(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = self.sign_in.as_mut() {
            form.pending = None;
            form.attempt += 1;
        }
        cx.notify();
    }

    // Updates

    fn start_updates(&mut self, cx: &mut Context<Self>) {
        // A downloaded update goes in when the app quits, unless the user restarted for it.
        cx.on_app_quit(|this, _| {
            if let UpdateState::Ready(staged) = &this.update {
                let _ = update::install(staged);
            }
            async {}
        })
        .detach();
        self._updates = Some(cx.spawn(async move |this, cx| {
            cx.background_spawn(async { update::clean_up() }).await;
            loop {
                if this
                    .update(cx, |this, cx| this.check_for_updates(false, cx))
                    .is_err()
                {
                    return;
                }
                cx.background_executor().timer(UPDATE_EVERY).await;
            }
        }));
    }

    fn check_for_updates(&mut self, manual: bool, cx: &mut Context<Self>) {
        if matches!(
            self.update,
            UpdateState::Checking { .. } | UpdateState::Downloading(_) | UpdateState::Ready(_)
        ) {
            return;
        }
        self.update = UpdateState::Checking { manual };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let found = cx.background_spawn(async { update::check() }).await;
            let release = match found {
                Ok(Some(release)) => release,
                Ok(None) | Err(_) => {
                    let _ = this.update(cx, |this, cx| {
                        this.update = match (manual, found.is_ok()) {
                            (false, _) => UpdateState::Idle,
                            (true, true) => UpdateState::UpToDate,
                            (true, false) => UpdateState::CheckFailed,
                        };
                        cx.notify();
                    });
                    if manual {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(6))
                            .await;
                        let _ = this.update(cx, |this, cx| {
                            if matches!(
                                this.update,
                                UpdateState::UpToDate | UpdateState::CheckFailed
                            ) {
                                this.update = UpdateState::Idle;
                                cx.notify();
                            }
                        });
                    }
                    return;
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.update = UpdateState::Downloading(release.version.clone());
                cx.notify();
            });
            let wanted = release.clone();
            let staged = cx
                .background_spawn(async move { update::download(&wanted) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.update = match staged {
                    Ok(staged) => UpdateState::Ready(staged),
                    Err(_) => UpdateState::Manual {
                        version: release.version,
                        page: release.page,
                    },
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn check_for_updates_action(
        &mut self,
        _: &CheckForUpdates,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.check_for_updates(true, cx);
    }

    fn restart_to_update(&mut self, cx: &mut Context<Self>) {
        let UpdateState::Ready(staged) = std::mem::replace(&mut self.update, UpdateState::Idle)
        else {
            return;
        };
        match update::install(&staged) {
            Ok(()) => {
                update::relaunch(&staged);
                cx.quit();
            }
            Err(_) => {
                self.update = UpdateState::Manual {
                    version: staged.version,
                    page: update::RELEASES_PAGE.into(),
                };
                cx.notify();
            }
        }
    }

    fn render_update(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (title, text, actions): (String, String, Vec<AnyElement>) = match &self.update {
            UpdateState::Idle | UpdateState::Checking { manual: false } => return None,
            UpdateState::Downloading(version) => (
                "Downloading update".into(),
                format!("Getting version {version} ready."),
                vec![],
            ),
            UpdateState::Checking { manual: true } => {
                ("Checking for updates…".into(), String::new(), vec![])
            }
            UpdateState::UpToDate => (
                "You're up to date".into(),
                format!("Version {} is the latest.", update::current_version()),
                vec![],
            ),
            UpdateState::CheckFailed => (
                "Couldn't check for updates".into(),
                "Try again in a bit.".into(),
                vec![],
            ),
            UpdateState::Ready(staged) => (
                "Update ready".into(),
                format!(
                    "Version {} installs when you restart or quit.",
                    staged.version
                ),
                vec![
                    ui::primary("restart-update", "Restart now")
                        .h(px(28.))
                        .on_click(cx.listener(|this, _, _, cx| this.restart_to_update(cx)))
                        .into_any_element(),
                    ui::ghost("whats-new", "What's new")
                        .h(px(28.))
                        .on_click(cx.listener(|_, _, _, cx| cx.open_url(update::RELEASES_PAGE)))
                        .into_any_element(),
                ],
            ),
            UpdateState::Manual { version, page } => {
                let page = page.clone();
                (
                    format!("Version {version} is out"),
                    "This copy can't update itself. Download the new one to replace it.".into(),
                    vec![
                        ui::secondary_button("download-update", "Download")
                            .h(px(28.))
                            .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&page)))
                            .into_any_element(),
                    ],
                )
            }
        };
        Some(
            div()
                .flex_none()
                .mx(px(10.))
                .mb(px(10.))
                .p(px(12.))
                .flex()
                .flex_col()
                .gap(px(4.))
                .rounded(px(10.))
                .bg(ui::raised())
                .border_1()
                .border_color(ui::border())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .text_size(px(13.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(ui::text())
                        .child(ui::icon("arrow-down", 14., ui::mint()))
                        .child(title),
                )
                .when(!text.is_empty(), |card| {
                    card.child(
                        div()
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(ui::faint())
                            .child(text),
                    )
                })
                .when(!actions.is_empty(), |card| {
                    card.child(div().mt(px(8.)).flex().gap(px(6.)).children(actions))
                })
                .into_any_element(),
        )
    }

    fn sign_out(&mut self, _: &SignOut, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_server(cx);
        config::forget();
        self.api = None;
        self.servers.clear();
        self.show_sign_in(None, window, cx);
    }

    fn load_servers(&mut self, cx: &mut Context<Self>) {
        let Some(api) = self.api.clone() else { return };
        self.servers_loading = true;
        cx.spawn(async move |this, cx| {
            let result = cx.background_spawn(async move { api.servers() }).await;
            let _ = this.update(cx, |this, cx| {
                this.servers_loading = false;
                match result {
                    Ok(servers) => {
                        this.servers = servers;
                        this.servers_error = None;
                    }
                    Err(error) => this.servers_error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // A server

    fn enter_server(&mut self, server: ServerInfo, cx: &mut Context<Self>) {
        self.switcher_open = false;
        if self
            .server
            .as_ref()
            .is_some_and(|current| current.identifier == server.identifier)
        {
            return cx.notify();
        }
        self.leave_server(cx);
        let Some(api) = self.api.clone() else { return };
        let (socket, incoming) = live::connect(api, server.identifier.clone());
        self.socket = Some(socket);
        self.conn = Conn::Connecting;
        self.server = Some(server);
        self._pump = Some(cx.spawn(async move |this, cx| {
            while let Ok(event) = incoming.recv().await {
                if this.update(cx, |this, cx| this.on_live(event, cx)).is_err() {
                    break;
                }
            }
        }));
        self.expanded.insert("/".into());
        self.load_dir("/".into(), cx);
        self.view = View::Console;
        self.ensure_console(cx);
        self.load_resources(cx);
        // Picks up a start someone already queued, and stops at once if there's none.
        self.poll_queue(cx);
    }

    fn leave_server(&mut self, cx: &mut Context<Self>) {
        self.close_file(cx);
        if let Some(socket) = self.socket.take() {
            socket.close();
        }
        self._pump = None;
        self.console = None;
        self._console_pump = None;
        self.console_lines.clear();
        self.console_notice = None;
        self.server_state = None;
        self.usage = None;
        self.samples.clear();
        self.pending_power = None;
        self.kill_armed = None;
        self.power_notice = None;
        self.queued = None;
        self._queue_poll = None;
        self.console_query.clear();
        self.console_filter
            .update(cx, |field, cx| field.set("", 0..0, cx));
        self.reloads.clear();
        self.watch = None;
        self.report_open = false;
        self.tree_edit = None;
        self.tree_error = None;
        self.row_menu = None;
        self.confirm_delete = None;
        self.target_dir = "/".into();
        self.server = None;
        self.people.clear();
        self.you = None;
        self.dirs.clear();
        self.expanded.clear();
        cx.notify();
    }

    fn load_dir(&mut self, dir: String, cx: &mut Context<Self>) {
        let (Some(api), Some(server)) = (self.api.clone(), self.server.clone()) else {
            return;
        };
        let state = self.dirs.entry(dir.clone()).or_default();
        state.loading = true;
        state.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let path = dir.clone();
            let result = cx
                .background_spawn(async move { api.files(&server.identifier, &path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                let state = this.dirs.entry(dir).or_default();
                state.loading = false;
                match result {
                    Ok(entries) => state.entries = entries,
                    Err(error) => state.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_dir(&mut self, dir: String, cx: &mut Context<Self>) {
        self.target_dir = dir.clone();
        if !self.expanded.remove(&dir) {
            self.expanded.insert(dir.clone());
            if !self.dirs.contains_key(&dir) {
                self.load_dir(dir, cx);
            }
        }
        cx.notify();
    }

    fn refresh_tree(&mut self, cx: &mut Context<Self>) {
        let open: Vec<String> = self.expanded.iter().cloned().collect();
        for dir in open {
            self.load_dir(dir, cx);
        }
    }

    /// Fetches a player's head once and keeps it for the session.
    fn fetch_head(&mut self, uuid: String, cx: &mut Context<Self>) {
        if self.heads.contains_key(&uuid) {
            return;
        }
        let Some(api) = self.api.clone() else { return };
        self.heads.insert(uuid.clone(), None);
        cx.spawn(async move |this, cx| {
            let asked = uuid.clone();
            let bytes = cx.background_spawn(async move { api.avatar(&asked) }).await;
            if let Ok(bytes) = bytes {
                let _ = this.update(cx, |this, cx| {
                    this.heads.insert(
                        uuid,
                        Some(Arc::new(Image::from_bytes(ImageFormat::Png, bytes))),
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn open_file(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let path = normalize_path(&path);
        if self
            .editor
            .read(cx)
            .doc
            .as_ref()
            .is_some_and(|doc| doc.path == path)
        {
            // Clicking the open file comes back to it from the Console page.
            self.view = View::Files;
            window.focus(&self.editor.read(cx).focus_handle(cx), cx);
            return cx.notify();
        }
        self.close_file(cx);
        let Some(socket) = self.socket.clone() else {
            return;
        };
        let number = self.next_doc;
        self.next_doc += 1;
        let doc = LiveDoc::new(number, path.clone());
        let marks = self.marks_for(&path);
        self.editor.update(cx, |editor, cx| {
            editor.open(doc, socket.clone(), cx);
            editor.set_marks(marks, cx);
        });
        self.target_dir = parent_of(&path);
        self.view = View::Files;
        self.apply_ai(cx);
        if matches!(self.conn, Conn::Live) {
            socket.send(json!({ "t": "open", "doc": number, "path": path }));
            socket.send(json!({ "t": "here", "path": path }));
        }
        self.notice = None;
        window.focus(&self.editor.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    /// Points the editor's AI suggestions at the current server, enabled or not per the setting.
    fn apply_ai(&mut self, cx: &mut Context<Self>) {
        let ai = self
            .api
            .clone()
            .zip(self.server.clone())
            .map(|(api, server)| Ai {
                api,
                server: server.identifier,
                enabled: self.ai_choice == Some(true),
            });
        self.editor.update(cx, |editor, cx| editor.set_ai(ai, cx));
    }

    fn choose_ai(&mut self, on: bool, cx: &mut Context<Self>) {
        self.ai_choice = Some(on);
        let mut saved = config::load().unwrap_or_default();
        saved.ai_suggestions = Some(on);
        let _ = config::save(&saved);
        self.apply_ai(cx);
        cx.notify();
    }

    /// The settings menu's MCP switch. It is remembered in the config folder.
    fn choose_mcp(&mut self, on: bool, cx: &mut Context<Self>) {
        self.mcp_on = Some(on);
        let mut saved = config::load().unwrap_or_default();
        saved.mcp_enabled = on;
        let _ = config::save(&saved);
        if on {
            self.start_mcp();
        } else {
            self.mcp_server = None;
            self.mcp_error = None;
        }
        cx.notify();
    }

    fn start_mcp(&mut self) {
        match mcp::start() {
            Ok(server) => {
                self.mcp_server = Some(server);
                self.mcp_error = None;
            }
            Err(error) => {
                self.mcp_server = None;
                self.mcp_error = Some(format!("Couldn't listen on port {}: {error}", mcp::PORT));
            }
        }
    }

    fn close_file(&mut self, cx: &mut Context<Self>) {
        let closed = self.editor.update(cx, |editor, cx| editor.close(cx));
        if let (Some(doc), Some(socket)) = (closed, &self.socket) {
            socket.send(json!({ "t": "close", "doc": doc.number }));
            socket.send(json!({ "t": "here", "path": Value::Null }));
        }
    }

    fn on_live(&mut self, event: Incoming, cx: &mut Context<Self>) {
        match event {
            Incoming::Open => self.conn = Conn::Connecting,
            Incoming::Closed { denied } => {
                self.conn = if denied { Conn::Denied } else { Conn::Offline };
                self.people.clear();
                self.editor
                    .update(cx, |editor, cx| editor.set_people(Vec::new(), cx));
            }
            Incoming::Binary(number, data) => {
                self.editor.update(cx, |editor, cx| {
                    if editor.doc.as_ref().is_some_and(|doc| doc.number == number) {
                        editor.handle_binary(&data, cx);
                    }
                });
            }
            Incoming::Text(message) => self.on_message(message, cx),
        }
        cx.notify();
    }

    fn on_message(&mut self, message: Value, cx: &mut Context<Self>) {
        let number = message["doc"].as_u64().map(|n| n as u32);
        let is_ours = |this: &Self, cx: &Context<Self>| {
            number.is_some() && this.editor.read(cx).doc.as_ref().map(|doc| doc.number) == number
        };
        match message["t"].as_str().unwrap_or_default() {
            "hello" => {
                self.you = serde_json::from_value(message["you"].clone()).ok();
                if let Some(uuid) = self.you.as_ref().and_then(|you| you.uuid.clone()) {
                    self.fetch_head(uuid, cx);
                }
                self.conn = Conn::Live;
                if let (Some(socket), Some(doc)) = (&self.socket, &self.editor.read(cx).doc) {
                    socket.send(json!({ "t": "open", "doc": doc.number, "path": doc.path }));
                    socket.send(json!({ "t": "here", "path": doc.path }));
                }
            }
            "people" => {
                self.people = serde_json::from_value(message["people"].clone()).unwrap_or_default();
                let uuids: Vec<String> =
                    self.people.iter().filter_map(|p| p.uuid.clone()).collect();
                for uuid in uuids {
                    self.fetch_head(uuid, cx);
                }
                let people = self.people.clone();
                self.editor
                    .update(cx, |editor, cx| editor.set_people(people, cx));
            }
            "doc" if is_ours(self, cx) => {
                let epoch = message["epoch"].as_str().map(str::to_owned);
                let eol = message["eol"].as_str().unwrap_or("lf").to_owned();
                let edit = message["edit"].as_bool().unwrap_or(false);
                self.editor.update(cx, |editor, cx| {
                    if let Some(doc) = editor.doc.as_mut() {
                        if doc.epoch.is_some() && doc.epoch != epoch {
                            doc.reset();
                        }
                        doc.epoch = epoch;
                        doc.eol = eol;
                        doc.can_edit = edit;
                        doc.error = None;
                    }
                    editor.joined(cx);
                });
            }
            "status" if is_ours(self, cx) => {
                let status: DocStatus =
                    serde_json::from_value(message["status"].clone()).unwrap_or_default();
                self.editor.update(cx, |editor, _| {
                    if let Some(doc) = editor.doc.as_mut() {
                        if let Some(eol) = &status.eol {
                            doc.eol = eol.clone();
                        }
                        doc.status = status;
                    }
                });
            }
            "doc-error" if is_ours(self, cx) => {
                let reason = match message["reason"].as_str().unwrap_or_default() {
                    "too-large" => "This file is over 1 MB, which live editing doesn't take.",
                    "not-text" => "This isn't a text file.",
                    "missing" => "This file doesn't exist any more.",
                    "limit" => "Too many files open on this server right now.",
                    "bad-path" => "That path isn't allowed.",
                    _ => "The live service can't open this file right now.",
                };
                self.editor.update(cx, |editor, _| {
                    if let Some(doc) = editor.doc.as_mut() {
                        doc.error = Some(reason.into());
                    }
                });
            }
            "access" => {
                let edit = message["edit"].as_bool().unwrap_or(false);
                self.editor.update(cx, |editor, _| {
                    if let Some(doc) = editor.doc.as_mut() {
                        doc.can_edit = edit;
                    }
                });
            }
            "error" if message["reason"] == "no-access" => self.conn = Conn::Denied,
            _ => {}
        }
    }

    // Saving

    fn save(&mut self, _: &Save, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(task) = self.write_doc(cx) {
            task.detach();
        }
    }

    /// Saves the open file. `None` when there's nothing this person can save; the task says
    /// whether the save went through.
    fn write_doc(&mut self, cx: &mut Context<Self>) -> Option<Task<bool>> {
        let editor = self.editor.read(cx);
        let doc = editor.doc.as_ref()?;
        if !editor.editable() || self.saving {
            return None;
        }
        let (Some(api), Some(server), Some(socket)) =
            (self.api.clone(), self.server.clone(), self.socket.clone())
        else {
            return None;
        };
        let number = doc.number;
        let path = doc.path.clone();
        let text = if doc.eol == "crlf" {
            editor.content().replace('\n', "\r\n")
        } else {
            editor.content().to_owned()
        };
        socket.send(json!({ "t": "saving", "doc": number }));
        self.saving = true;
        self.notice = None;
        cx.notify();
        Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { api.write(&server.identifier, &path, &text) })
                .await;
            this.update(cx, |this, cx| {
                this.saving = false;
                let saved = match result {
                    Ok(()) => {
                        socket.send(json!({ "t": "saved", "doc": number }));
                        true
                    }
                    Err(error) => {
                        this.notice = Some(format!("Couldn't save: {error}"));
                        false
                    }
                };
                cx.notify();
                saved
            })
            .unwrap_or(false)
        }))
    }

    fn resolve(&mut self, use_disk: bool, cx: &mut Context<Self>) {
        if let (Some(socket), Some(doc)) = (&self.socket, &self.editor.read(cx).doc) {
            let t = if use_disk { "use-disk" } else { "keep-ours" };
            socket.send(json!({ "t": t, "doc": doc.number }));
        }
    }

    fn close_file_action(&mut self, _: &CloseFile, _: &mut Window, cx: &mut Context<Self>) {
        self.close_file(cx);
        cx.notify();
    }

    // Drawing

    fn others(&self) -> Vec<Person> {
        let own = self.you.as_ref().map(|you| you.who.clone());
        let mut seen = Vec::new();
        self.people
            .iter()
            .filter(|person| {
                if Some(&person.who) == own.as_ref() || seen.contains(&person.who) {
                    return false;
                }
                seen.push(person.who.clone());
                true
            })
            .cloned()
            .collect()
    }

    /// A player's head, or a square in their colour until the image arrives.
    fn head(&self, uuid: Option<&String>, colour: u32, size: f32) -> AnyElement {
        match uuid
            .and_then(|uuid| self.heads.get(uuid))
            .cloned()
            .flatten()
        {
            Some(image) => img(image)
                .size(px(size))
                .flex_none()
                .rounded(px(size * 0.22))
                .into_any_element(),
            None => div()
                .size(px(size))
                .flex_none()
                .rounded(px(size * 0.22))
                .bg(rgb(colour))
                .into_any_element(),
        }
    }

    /// Top strip that drags the window. On macOS it sits under the traffic lights; elsewhere the
    /// system title bar is kept, so the strip can be shorter.
    fn drag_strip(height: f32) -> gpui::Div {
        let height = if cfg!(target_os = "macos") {
            height
        } else {
            (height - 8.).max(0.)
        };
        let strip = div().h(px(height)).flex_none();
        if cfg!(windows) {
            // Windows has no system title bar here (GPUI leaves that to the app), so this strip is
            // the caption: dragging, Aero Snap and double-click to maximize all come from Windows.
            // Buttons inside it need `.occlude()`, or clicks on them would start a drag.
            strip.window_control_area(gpui::WindowControlArea::Drag)
        } else {
            strip.on_mouse_down(MouseButton::Left, |_, window, _| window.start_window_move())
        }
    }

    /// Minimize, maximize/restore and close, drawn the Windows way. Only on Windows.
    fn window_controls(window: &Window) -> Option<AnyElement> {
        if !cfg!(windows) {
            return None;
        }
        let button =
            |id: &'static str, icon: &'static str, area: gpui::WindowControlArea, close: bool| {
                div()
                    .id(id)
                    .w(px(46.))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .occlude()
                    .window_control_area(area)
                    .child(ui::icon(icon, 14., ui::secondary()))
                    .hover(move |style| {
                        if close {
                            style.bg(rgb(0xc42b1c))
                        } else {
                            style.bg(ui::tint(0xffffff, 0.06))
                        }
                    })
            };
        let maximize = if window.is_maximized() {
            "copy"
        } else {
            "square"
        };
        Some(
            div()
                .flex_none()
                .h_full()
                .flex()
                .child(button(
                    "window-minimize",
                    "minus",
                    gpui::WindowControlArea::Min,
                    false,
                ))
                .child(button(
                    "window-maximize",
                    maximize,
                    gpui::WindowControlArea::Max,
                    false,
                ))
                .child(button(
                    "window-close",
                    "x",
                    gpui::WindowControlArea::Close,
                    true,
                ))
                .into_any_element(),
        )
    }

    fn render_sign_in(&self, form: &SignIn, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let mut column = div()
            .w(px(340.))
            .flex()
            .flex_col()
            .items_center()
            .child(ui::logo_mark(48.))
            .child(
                div()
                    .mt(px(20.))
                    .text_size(px(20.))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(ui::text())
                    .child(if form.pending.is_some() {
                        "Finish in your browser"
                    } else {
                        "SwiftServers Companion"
                    }),
            );
        match &form.pending {
            None => {
                column = column
                    .child(
                        div()
                            .mt(px(8.))
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .text_color(ui::muted())
                            .text_center()
                            .child("Edit your server files on your computer, live with everyone who has them open in the panel."),
                    )
                    .child(
                        ui::primary("sign-in", if form.busy { "Opening your browser…" } else { "Sign in with your browser" })
                            .mt(px(28.))
                            .w_full()
                            .h(px(36.))
                            .on_click(cx.listener(|this, _, _, cx| this.start_sign_in(cx))),
                    );
            }
            Some(pending) => {
                let url = pending.url.clone();
                column = column
                    .child(
                        div()
                            .mt(px(8.))
                            .text_size(px(13.))
                            .line_height(px(20.))
                            .text_color(ui::muted())
                            .text_center()
                            .child("Check the panel shows this code, then click Allow."),
                    )
                    .child(
                        div()
                            .mt(px(24.))
                            .w_full()
                            .h(px(56.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(10.))
                            .bg(ui::surface())
                            .border_1()
                            .border_color(ui::border())
                            .font_family("Geist Mono")
                            .text_size(px(22.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(ui::text())
                            .child(
                                pending
                                    .code
                                    .chars()
                                    .flat_map(|ch| [ch, ' '])
                                    .collect::<String>()
                                    .trim_end()
                                    .to_owned(),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(14.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(px(12.))
                            .text_color(ui::faint())
                            .child(ui::icon("loader-circle", 14., ui::faint()))
                            .child("Waiting for you to allow it"),
                    )
                    .child(
                        div()
                            .mt(px(24.))
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(
                                ui::secondary_button("reopen", "Open the page again")
                                    .w_full()
                                    .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
                            )
                            .child(
                                ui::ghost("cancel", "Cancel").w_full().on_click(
                                    cx.listener(|this, _, _, cx| this.cancel_sign_in(cx)),
                                ),
                            ),
                    );
            }
        }
        if let Some(error) = &form.error {
            column = column.child(
                div()
                    .mt(px(16.))
                    .text_size(px(12.))
                    .text_color(ui::danger())
                    .text_center()
                    .child(error.clone()),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(ui::canvas())
            .child(
                Self::drag_strip(52.)
                    .w_full()
                    .flex()
                    .justify_end()
                    .children(Self::window_controls(window)),
            )
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .pb(px(52.))
                    .child(column),
            )
            .into_any_element()
    }

    // The sidebar.

    fn render_switcher(&self, cx: &mut Context<Self>) -> AnyElement {
        let name = self.server.as_ref().map(|server| server.name.clone());
        let row = div()
            .id("switcher")
            .mx(px(8.))
            .h(px(44.))
            .px(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|style| style.bg(ui::hover()))
            .when(self.switcher_open, |row| row.bg(ui::hover()))
            .child(
                div()
                    .size(px(28.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(7.))
                    .bg(ui::raised())
                    .border_1()
                    .border_color(ui::border())
                    .child(ui::icon("server", 15., ui::muted())),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(ui::text())
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(name.clone().unwrap_or_else(|| "Choose a server".into())),
                    )
                    .children(self.server.as_ref().map(|server| {
                        div()
                            .text_size(px(11.))
                            .text_color(ui::faint())
                            .child(server.identifier.clone())
                    })),
            )
            .child(ui::icon("chevron-down", 14., ui::faint()))
            .on_click(cx.listener(|this, _, _, cx| {
                // Clicking this row while the menu is open closes it via on_mouse_down_out first,
                // so don't let the same click open it again.
                let just_closed = this
                    .switcher_closed_at
                    .is_some_and(|at| at.elapsed().as_millis() < 300);
                this.switcher_open = !this.switcher_open && !just_closed;
                cx.notify();
            }));

        let menu = self.switcher_open.then(|| {
            let current = self.server.as_ref().map(|server| server.identifier.clone());
            deferred(
                div()
                    .id("switcher-menu")
                    .absolute()
                    .top(px(48.))
                    .left(px(8.))
                    .w(px(244.))
                    .max_h(px(360.))
                    .overflow_y_scroll()
                    .p(px(4.))
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .bg(ui::popover())
                    .border_1()
                    .border_color(ui::border())
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.switcher_open = false;
                        this.switcher_closed_at = Some(std::time::Instant::now());
                        cx.notify();
                    }))
                    .children(self.servers.iter().map(|server| {
                        let picked = server.clone();
                        let here = current.as_deref() == Some(server.identifier.as_str());
                        div()
                            .id(SharedString::from(format!("server-{}", server.identifier)))
                            .h(px(32.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(if here { ui::text() } else { ui::secondary() })
                            .hover(|style| style.bg(ui::hover()).text_color(ui::text()))
                            .child(ui::icon("server", 15., ui::faint()))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(server.name.clone()),
                            )
                            .children(here.then(|| ui::icon("check", 14., ui::mint())))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.enter_server(picked.clone(), cx)
                            }))
                    }))
                    .children(self.servers.is_empty().then(|| {
                        div()
                            .px(px(8.))
                            .py(px(6.))
                            .text_size(px(12.))
                            .text_color(ui::faint())
                            .child("No servers on this account")
                    })),
            )
            .with_priority(1)
        });

        div()
            .relative()
            .child(row)
            .children(menu)
            .into_any_element()
    }

    /// Flattens the expanded folders into rows, depth first.
    fn tree_rows(&self, dir: &str, depth: usize, out: &mut Vec<(usize, String, FileEntry)>) {
        let Some(state) = self.dirs.get(dir) else {
            return;
        };
        for entry in &state.entries {
            let path = normalize_path(&format!("{dir}/{}", entry.name));
            out.push((depth, path.clone(), entry.clone()));
            if !entry.is_file && self.expanded.contains(&path) {
                self.tree_rows(&path, depth + 1, out);
            }
        }
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let open_path = self
            .editor
            .read(cx)
            .doc
            .as_ref()
            .map(|doc| doc.path.clone());
        let others = self.others();
        let mut rows = Vec::new();
        self.tree_rows("/", 0, &mut rows);
        let root = self.dirs.get("/");
        let mut list = div()
            .id("tree")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pb(px(8.))
            .flex()
            .flex_col()
            // Files dragged in from the computer land in the folder the tree points at.
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                window.activate_window();
                this.upload_paths(paths.paths().to_vec(), cx);
            }));
        if let Some(error) = root.and_then(|root| root.error.clone()) {
            list = list.child(
                div()
                    .px(px(16.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(ui::danger())
                    .child(error),
            );
        } else if root.is_none_or(|root| root.loading && root.entries.is_empty()) {
            list = list.child(
                div()
                    .px(px(16.))
                    .py(px(6.))
                    .text_size(px(12.))
                    .text_color(ui::faint())
                    .child("Loading files…"),
            );
        }
        let new_in = match &self.tree_edit {
            Some(TreeEdit::NewFile { dir }) => Some((dir.clone(), true)),
            Some(TreeEdit::NewFolder { dir }) => Some((dir.clone(), false)),
            _ => None,
        };
        let renaming = match &self.tree_edit {
            Some(TreeEdit::Rename { path }) => Some(path.clone()),
            _ => None,
        };
        if let Some((_, is_file)) = new_in.as_ref().filter(|(dir, _)| dir == "/") {
            list = list.child(self.edit_row(0, *is_file, None));
        }
        for (depth, path, entry) in rows {
            if renaming.as_deref() == Some(path.as_str()) {
                list = list.child(self.edit_row(depth, entry.is_file, Some(path.clone())));
                continue;
            }
            let active = self.view == View::Files && open_path.as_deref() == Some(path.as_str());
            let expanded = self.expanded.contains(&path);
            let too_big = entry.is_file && entry.size > 1024 * 1024;
            let (glyph, tone) = if entry.is_file {
                ui::file_icon(&entry.name)
            } else {
                (
                    if expanded { "folder-open" } else { "folder" },
                    rgb(ui::FOLDER).into(),
                )
            };
            let here: Vec<u32> = others
                .iter()
                .filter(|person| person.path.as_deref() == Some(path.as_str()))
                .map(|person| COLOURS[person.colour as usize % COLOURS.len()])
                .collect();
            let mut row = div()
                .id(SharedString::from(format!("row-{path}")))
                .mx(px(6.))
                .h(px(28.))
                .pl(px(6. + depth as f32 * 14.))
                .pr(px(8.))
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .rounded(px(6.))
                .text_size(px(13.))
                .cursor_pointer()
                .child(
                    div()
                        .w(px(14.))
                        .flex_none()
                        .children((!entry.is_file).then(|| {
                            ui::icon(
                                if expanded {
                                    "chevron-down"
                                } else {
                                    "chevron-right"
                                },
                                14.,
                                ui::dim(),
                            )
                        })),
                )
                .child(ui::icon(glyph, 16., tone))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_color(if active {
                            ui::text()
                        } else if too_big {
                            ui::dim()
                        } else {
                            ui::secondary()
                        })
                        .when(active || !entry.is_file, |name| {
                            name.font_weight(gpui::FontWeight::MEDIUM)
                        })
                        .child(entry.name.clone()),
                )
                .children(here.into_iter().take(3).map(|colour| {
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded_full()
                        .bg(rgb(colour))
                }));
            row = if active {
                row.bg(ui::hover())
            } else {
                row.hover(|style| style.bg(ui::tint(0xffffff, 0.045)))
            };
            let menu_path = path.clone();
            let is_file = entry.is_file;
            row = row.on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    this.row_menu = Some(RowMenu {
                        path: menu_path.clone(),
                        is_file,
                        at: event.position,
                    });
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
            let new_here = new_in
                .as_ref()
                .filter(|(dir, _)| !entry.is_file && *dir == path && expanded)
                .map(|(_, is_file)| *is_file);
            row = if !entry.is_file {
                row.on_click(cx.listener(move |this, _, _, cx| this.toggle_dir(path.clone(), cx)))
            } else if too_big {
                row.cursor_default()
            } else {
                row.on_click(
                    cx.listener(move |this, _, window, cx| {
                        this.open_file(path.clone(), window, cx)
                    }),
                )
            };
            list = list.child(row);
            if let Some(is_file) = new_here {
                list = list.child(self.edit_row(depth + 1, is_file, None));
            }
        }
        if let Some(error) = &self.tree_error {
            list = list.child(
                div()
                    .mx(px(12.))
                    .mt(px(4.))
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(ui::tint(0xf14c4c, 0.12))
                    .text_size(px(12.))
                    .text_color(ui::danger())
                    .child(error.clone()),
            );
        }
        list.into_any_element()
    }

    fn render_people(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let others = self.others();
        if others.is_empty() {
            return None;
        }
        Some(
            div()
                .flex_none()
                .pt(px(8.))
                .pb(px(6.))
                .border_t_1()
                .border_color(ui::border())
                .child(section_label("Here now"))
                .children(others.into_iter().map(|person| {
                    let colour = COLOURS[person.colour as usize % COLOURS.len()];
                    let path = person.path.clone();
                    let mut row = div()
                        .id(SharedString::from(format!("person-{}", person.conn)))
                        .mx(px(6.))
                        .h(px(30.))
                        .px(px(8.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(6.))
                        .text_size(px(13.))
                        .child(self.head(person.uuid.as_ref(), colour, 18.))
                        .child(
                            div()
                                .text_color(ui::secondary())
                                .flex_none()
                                .child(person.name.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(px(12.))
                                .text_color(ui::dim())
                                .child(
                                    path.as_deref().map(file_name).unwrap_or("Files").to_owned(),
                                ),
                        )
                        .child(
                            div()
                                .size(px(6.))
                                .flex_none()
                                .rounded_full()
                                .bg(rgb(colour)),
                        );
                    if let Some(path) = path {
                        row = row
                            .cursor_pointer()
                            .hover(|style| style.bg(ui::tint(0xffffff, 0.045)))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_file(path.clone(), window, cx)
                            }));
                    }
                    row
                }))
                .into_any_element(),
        )
    }

    fn render_account(&self, cx: &mut Context<Self>) -> AnyElement {
        let you = self.you.as_ref();
        div()
            .flex_none()
            .h(px(52.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_t_1()
            .border_color(ui::border())
            .child(match you {
                Some(you) => self.head(
                    you.uuid.as_ref(),
                    COLOURS[you.colour as usize % COLOURS.len()],
                    26.,
                ),
                None => div()
                    .size(px(26.))
                    .flex_none()
                    .rounded(px(6.))
                    .bg(ui::raised())
                    .into_any_element(),
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(ui::text())
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(
                                you.map(|you| you.name.clone())
                                    .unwrap_or_else(|| "Signed in".into()),
                            ),
                    )
                    .child(
                        div()
                            .id("version")
                            .text_size(px(11.))
                            .text_color(ui::faint())
                            .cursor_pointer()
                            .hover(|style| style.text_color(ui::muted()))
                            .tooltip(|_, cx| cx.new(|_| Tip("Check for updates")).into())
                            .child(format!("Version {}", update::current_version()))
                            .on_click(
                                cx.listener(|this, _, _, cx| this.check_for_updates(true, cx)),
                            ),
                    ),
            )
            .child(
                ui::icon_button("settings", "settings-2")
                    .tooltip(|_, cx| cx.new(|_| Tip("Settings")).into())
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.view == View::Settings {
                            this.view = this.settings_return;
                        } else {
                            this.settings_return = this.view;
                            this.view = View::Settings;
                        }
                        cx.notify();
                    })),
            )
            .child(
                ui::icon_button("sign-out", "log-out")
                    .tooltip(|_, cx| cx.new(|_| Tip("Sign out")).into())
                    .on_click(
                        cx.listener(|this, _, window, cx| this.sign_out(&SignOut, window, cx)),
                    ),
            )
            .into_any_element()
    }

    /// The Settings page: a category rail and the category's settings.
    fn render_settings(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let controls = Self::window_controls(window);
        let header = Self::drag_strip(52.)
            .w_full()
            .pl(px(16.))
            .pr(px(if controls.is_some() { 0. } else { 16. }))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(ui::surface())
            .border_b_1()
            .border_color(ui::border())
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(ui::text())
                    .child("Settings"),
            )
            .child(div().flex_1())
            .children(controls);
        let categories = div()
            .w(px(200.))
            .h_full()
            .flex_none()
            .p(px(10.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .border_r_1()
            .border_color(ui::border())
            .child(
                div()
                    .id("settings-experimental")
                    .h(px(32.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .bg(ui::hover())
                    .text_size(px(13.))
                    .text_color(ui::text())
                    .child(ui::icon("flask-conical", 15., ui::mint()))
                    .child("Experimental"),
            );
        let page = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .p(px(24.))
            .flex()
            .flex_col()
            .gap(px(16.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(ui::text())
                            .child("Experimental"),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(ui::muted())
                            .child(
                                "Features that are still being worked on. They can change or go away.",
                            ),
                    ),
            )
            .child(self.render_mcp_setting(cx));
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(categories)
                    .child(page),
            )
            .into_any_element()
    }

    /// The MCP server switch, and once it's on, the address to copy.
    fn render_mcp_setting(&self, cx: &mut Context<Self>) -> AnyElement {
        let on = self.mcp_on == Some(true);
        let mut card = div()
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .rounded(px(12.))
            .bg(ui::surface())
            .border_1()
            .border_color(ui::border())
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(ui::text())
                                    .child("MCP server"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .line_height(px(17.))
                                    .text_color(ui::muted())
                                    .child("Lets an AI app read and change your files and use the console. Only this computer can reach it."),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-mcp-switch")
                            .mt(px(1.))
                            .w(px(34.))
                            .h(px(20.))
                            .px(px(3.))
                            .flex()
                            .items_center()
                            .when(on, |switch| switch.justify_end())
                            .when(!on, |switch| switch.justify_start())
                            .rounded_full()
                            .cursor_pointer()
                            .bg(if on { ui::mint() } else { ui::border_strong() })
                            .child(
                                div()
                                    .size(px(14.))
                                    .rounded_full()
                                    .bg(if on { ui::canvas() } else { ui::faint() }),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.choose_mcp(!on, cx))),
                    ),
            );
        if let Some(url) = self.mcp_server.as_ref().map(|server| server.url()) {
            let copied = self.settings_copied;
            card = card.child(
                div()
                    .p(px(4.))
                    .pl(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .bg(ui::raised())
                    .border_1()
                    .border_color(ui::border())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family("Geist Mono")
                            .text_size(px(12.))
                            .text_color(ui::mint())
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .child(url),
                    )
                    .child(
                        div()
                            .id("copy-mcp-address")
                            .h(px(26.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(12.))
                            .text_color(if copied { ui::mint() } else { ui::secondary() })
                            .hover(|style| style.bg(ui::hover()).text_color(ui::text()))
                            .child(ui::icon(
                                if copied { "check" } else { "copy" },
                                14.,
                                if copied { ui::mint() } else { ui::faint() },
                            ))
                            .child(if copied { "Copied" } else { "Copy" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                let Some(url) = this.mcp_server.as_ref().map(|server| server.url())
                                else {
                                    return;
                                };
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(url));
                                this.settings_copied = true;
                                cx.notify();
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_secs(2))
                                        .await;
                                    let _ = this.update(cx, |this, cx| {
                                        this.settings_copied = false;
                                        cx.notify();
                                    });
                                })
                                .detach();
                            })),
                    ),
            );
        } else if let Some(error) = &self.mcp_error {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(ui::danger())
                    .child(error.clone()),
            );
        }
        card.into_any_element()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .w(px(260.))
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .bg(ui::surface())
            .border_r_1()
            .border_color(ui::border())
            .child(
                Self::drag_strip(52.)
                    .flex()
                    .items_center()
                    .pl(px(if cfg!(target_os = "macos") { 86. } else { 16. }))
                    .gap(px(8.))
                    .child(ui::logo_mark(20.))
                    .child(
                        div()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(ui::text())
                            .child("SwiftServers"),
                    ),
            )
            .child(self.render_switcher(cx))
            .when(self.server.is_some(), |sidebar| {
                let (state, tone) = self.state_label();
                let here = self.view == View::Console;
                sidebar
                    .child(
                        div()
                            .id("nav-console")
                            .mx(px(6.))
                            .mt(px(10.))
                            .h(px(32.))
                            .px(px(10.))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(8.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .text_size(px(13.))
                            .text_color(if here { ui::text() } else { ui::secondary() })
                            .when(here, |row| row.bg(ui::hover()))
                            .when(!here, |row| {
                                row.hover(|style| style.bg(ui::tint(0xffffff, 0.045)))
                            })
                            .child(ui::icon(
                                "terminal",
                                15.,
                                if here { ui::text() } else { ui::faint() },
                            ))
                            .child(
                                div()
                                    .flex_1()
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .child("Console"),
                            )
                            .child(div().size(px(6.)).rounded_full().bg(tone))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(ui::faint())
                                    .child(state),
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.show_console(window, cx)),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(10.))
                            .pr(px(10.))
                            .flex()
                            .items_center()
                            .child(div().flex_1().child(section_label("Files")))
                            .child(
                                ui::icon_button("new-file", "file-plus")
                                    .tooltip(|_, cx| cx.new(|_| Tip("New file")).into())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.new_file(&NewFile, window, cx)
                                    })),
                            )
                            .child(
                                ui::icon_button("new-folder", "folder-plus")
                                    .tooltip(|_, cx| cx.new(|_| Tip("New folder")).into())
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.new_folder(&NewFolder, window, cx)
                                    })),
                            )
                            .child(
                                ui::icon_button("refresh", "refresh-cw")
                                    .tooltip(|_, cx| cx.new(|_| Tip("Refresh")).into())
                                    .on_click(cx.listener(|this, _, _, cx| this.refresh_tree(cx))),
                            ),
                    )
                    .child(self.render_tree(cx))
            })
            .when(self.server.is_none(), |sidebar| {
                sidebar.child(div().flex_1())
            })
            .children(self.render_people(cx))
            .children(self.render_update(cx))
            .child(self.render_account(cx))
            .into_any_element()
    }

    // The main area.

    fn render_tab_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let editor = self.editor.read(cx);
        let doc = editor.doc.as_ref();
        let controls = Self::window_controls(window);
        let mut bar = Self::drag_strip(52.)
            .w_full()
            .pl(px(12.))
            .pr(px(if controls.is_some() { 0. } else { 12. }))
            .flex()
            .items_center()
            .gap(px(8.))
            .bg(ui::surface())
            .border_b_1()
            .border_color(ui::border());
        let Some(doc) = doc else {
            return bar
                .child(div().flex_1())
                .children(controls)
                .into_any_element();
        };
        let (glyph, tone) = ui::file_icon(&doc.path);
        bar = bar
            .child(
                div()
                    .id("tab")
                    .occlude()
                    .h(px(30.))
                    .pl(px(9.))
                    .pr(px(6.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .bg(ui::hover())
                    .text_size(px(12.))
                    .text_color(ui::text())
                    .child(ui::icon(glyph, 14., tone))
                    .child(file_name(&doc.path).to_owned())
                    .child(
                        div()
                            .id("tab-close")
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|style| style.bg(ui::tint(0xffffff, 0.08)))
                            .child(if doc.status.dirty {
                                div()
                                    .size(px(6.))
                                    .rounded_full()
                                    .bg(ui::warning())
                                    .into_any_element()
                            } else {
                                ui::icon("x", 12., ui::faint()).into_any_element()
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_file_action(&CloseFile, window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_size(px(12.))
                    .text_color(ui::dim())
                    .child(doc.path.trim_end_matches(file_name(&doc.path)).to_owned()),
            );

        let in_file: Vec<Person> = self
            .others()
            .into_iter()
            .filter(|person| person.path.as_deref() == Some(doc.path.as_str()))
            .collect();
        if !in_file.is_empty() {
            bar = bar.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .children(in_file.iter().map(|person| {
                        let colour = COLOURS[person.colour as usize % COLOURS.len()];
                        div()
                            .p(px(2.))
                            .rounded(px(7.))
                            .border_1()
                            .border_color(rgb(colour))
                            .child(self.head(person.uuid.as_ref(), colour, 18.))
                    })),
            );
        }
        if reload::is_script(&doc.path) {
            let label = match self.reloads.get(&doc.path) {
                Some(ReloadRun::Saving) => "Saving…",
                Some(ReloadRun::Reloading) => "Reloading…",
                _ => "Reload",
            };
            bar = bar.child(
                ui::secondary_button("reload-script", label)
                    .h(px(30.))
                    .occlude()
                    .tooltip(|_, cx| {
                        cx.new(|_| {
                            Tip(if cfg!(target_os = "macos") {
                                "Save, then reload with Skript (\u{21e7}\u{2318}S)"
                            } else {
                                "Save, then reload with Skript (Ctrl+Shift+S)"
                            })
                        })
                        .into()
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.reload_script(&ReloadScript, window, cx)
                    })),
            );
        }
        if editor.editable() {
            let label = if self.saving { "Saving…" } else { "Save" };
            let button = if doc.status.dirty {
                ui::primary("save", label)
            } else {
                ui::secondary_button("save", label)
            };
            bar = bar.child(
                button
                    .h(px(30.))
                    .occlude()
                    .when(controls.is_some(), |button| button.mr(px(8.)))
                    .on_click(cx.listener(|this, _, window, cx| this.save(&Save, window, cx))),
            );
        }
        bar.children(controls).into_any_element()
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let centre = div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(ui::canvas());
        if self.server.is_none() {
            let mut card = div()
                .w(px(420.))
                .flex()
                .flex_col()
                .rounded(px(12.))
                .bg(ui::surface())
                .border_1()
                .border_color(ui::border())
                .overflow_hidden();
            if let Some(error) = &self.servers_error {
                card = card.child(
                    div()
                        .p(px(16.))
                        .text_size(px(13.))
                        .text_color(ui::danger())
                        .child(error.clone()),
                );
            } else if self.servers.is_empty() {
                card = card.child(
                    div()
                        .p(px(16.))
                        .text_size(px(13.))
                        .text_color(ui::faint())
                        .child(if self.servers_loading {
                            "Loading your servers…"
                        } else {
                            "No servers on this account yet."
                        }),
                );
            }
            for (i, server) in self.servers.iter().enumerate() {
                let picked = server.clone();
                card =
                    card.child(
                        div()
                            .id(SharedString::from(format!("pick-{}", server.identifier)))
                            .h(px(52.))
                            .px(px(16.))
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .cursor_pointer()
                            .when(i > 0, |row| row.border_t_1().border_color(ui::border()))
                            .hover(|style| style.bg(ui::raised()))
                            .child(
                                div()
                                    .size(px(30.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(8.))
                                    .bg(ui::raised())
                                    .border_1()
                                    .border_color(ui::border())
                                    .child(ui::icon("server", 15., ui::muted())),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(ui::text())
                                            .child(server.name.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(ui::faint())
                                            .child(server.identifier.clone()),
                                    ),
                            )
                            .child(ui::icon("chevron-right", 16., ui::dim()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.enter_server(picked.clone(), cx)
                            })),
                    );
            }
            return centre
                .child(
                    div()
                        .w(px(420.))
                        .mb(px(12.))
                        .text_size(px(16.))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(ui::text())
                        .child("Choose a server"),
                )
                .child(card)
                .into_any_element();
        }
        // Offer up to three of the usual config files, if the server has them.
        let common = [
            "server.properties",
            "bukkit.yml",
            "spigot.yml",
            "paper-global.yml",
            "velocity.toml",
            "config.yml",
        ];
        let present: Vec<String> = self
            .dirs
            .get("/")
            .map(|root| {
                common
                    .iter()
                    .filter(|name| {
                        root.entries
                            .iter()
                            .any(|entry| entry.is_file && entry.name == **name)
                    })
                    .take(3)
                    .map(|name| (*name).to_owned())
                    .collect()
            })
            .unwrap_or_default();
        centre
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(ui::secondary())
                    .child("Open a file to start editing"),
            )
            .child(
                div()
                    .mt(px(4.))
                    .text_size(px(12.))
                    .text_color(ui::dim())
                    .child("Anyone with it open in the panel edits it with you."),
            )
            .child(
                div()
                    .mt(px(20.))
                    .flex()
                    .gap(px(8.))
                    .children(present.into_iter().map(|name| {
                        let (glyph, tone) = ui::file_icon(&name);
                        let path = format!("/{name}");
                        div()
                            .id(SharedString::from(format!("quick-{name}")))
                            .h(px(32.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .rounded(px(8.))
                            .bg(ui::surface())
                            .border_1()
                            .border_color(ui::border())
                            .text_size(px(12.))
                            .text_color(ui::secondary())
                            .cursor_pointer()
                            .hover(|style| style.bg(ui::raised()).text_color(ui::text()))
                            .child(ui::icon(glyph, 14., tone))
                            .child(name)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_file(path.clone(), window, cx)
                            }))
                    })),
            )
            .into_any_element()
    }

    fn banner(
        icon: &'static str,
        tone: gpui::Hsla,
        title: &'static str,
        text: &'static str,
    ) -> gpui::Div {
        div()
            .flex_none()
            .h(px(44.))
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(10.))
            .bg(ui::surface())
            .border_b_1()
            .border_color(ui::border())
            .text_size(px(12.))
            .child(ui::icon(icon, 15., tone))
            .child(
                div()
                    .text_color(ui::text())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(title),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .text_color(ui::faint())
                    .child(text),
            )
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let editor = self.editor.read(cx);
        let Some(doc) = editor.doc.as_ref() else {
            return self.render_empty(cx);
        };
        if let Some(error) = &doc.error {
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.))
                .bg(ui::canvas())
                .child(ui::icon("circle-alert", 20., ui::faint()))
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(ui::muted())
                        .child(error.clone()),
                )
                .into_any_element();
        }
        if !doc.live {
            return div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgb(0x1e1e1e))
                .text_size(px(12.))
                .text_color(ui::dim())
                .child("Opening…")
                .into_any_element();
        }
        let conflict = doc
            .status
            .outside
            .as_ref()
            .is_some_and(|outside| outside.conflict);
        let ask_ai = self.ai_choice.is_none() && editor.editable();
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .when(conflict, |body| {
                body.child(
                    Self::banner("circle-alert", ui::warning(), "Changed on the server", "Someone saved this file outside the editor while you had changes.")
                        .child(ui::ghost("keep-ours", "Keep mine").h(px(28.)).on_click(cx.listener(|this, _, _, cx| this.resolve(false, cx))))
                        .child(ui::secondary_button("use-disk", "Use the server's").h(px(28.)).on_click(cx.listener(|this, _, _, cx| this.resolve(true, cx)))),
                )
            })
            .when(ask_ai && !conflict, |body| {
                body.child(
                    Self::banner(
                        "sparkles",
                        ui::mint_bright(),
                        "AI suggestions",
                        "The code around your cursor goes to the AI through the panel. Tab accepts a suggestion.",
                    )
                    .child(ui::ghost("ai-off", "Not now").h(px(28.)).on_click(cx.listener(|this, _, _, cx| this.choose_ai(false, cx))))
                    .child(ui::primary("ai-on", "Turn on").h(px(28.)).on_click(cx.listener(|this, _, _, cx| this.choose_ai(true, cx)))),
                )
            })
            .child(div().flex_1().min_h_0().child(self.editor.clone()))
            .into_any_element()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let editor = self.editor.read(cx);
        let item = |text: String| div().text_color(ui::faint()).child(text);
        let mut bar = div()
            .h(px(26.))
            .flex_none()
            .px(px(12.))
            .flex()
            .items_center()
            .gap(px(16.))
            .bg(ui::surface())
            .border_t_1()
            .border_color(ui::border())
            .text_size(px(12.));
        if self.server.is_some() {
            let (dot, label) = match &self.conn {
                Conn::Connecting => (ui::warning(), "Connecting".to_owned()),
                Conn::Live => (ui::mint(), "Live".to_owned()),
                Conn::Offline => (ui::warning(), "Reconnecting".to_owned()),
                Conn::Denied => (ui::danger(), "No access to files".to_owned()),
            };
            bar = bar
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_color(ui::faint())
                        .child(div().size(px(6.)).rounded_full().bg(dot))
                        .child(label),
                )
                .child(
                    div()
                        .id("console-switch")
                        .h(px(20.))
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(if self.console_open {
                            ui::text()
                        } else {
                            ui::faint()
                        })
                        .when(self.console_open, |item| item.bg(ui::hover()))
                        .hover(|style| style.bg(ui::hover()).text_color(ui::text()))
                        .child(ui::icon("terminal", 13., ui::faint()))
                        .child("Console")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.toggle_console(&ToggleConsole, window, cx)
                        })),
                );
            if let Some(ReloadRun::Done(Outcome::Loaded { problems, .. })) = editor
                .doc
                .as_ref()
                .and_then(|doc| self.reloads.get(&doc.path))
                && visible(problems).is_empty()
            {
                bar = bar.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .text_color(ui::faint())
                        .child(ui::icon("circle-check", 13., ui::mint()))
                        .child("Reloaded without problems"),
                );
            }
        }
        if let Some(doc) = editor.doc.as_ref().filter(|doc| doc.live) {
            let saved = if doc.status.missing {
                Some(("Deleted on the server".to_owned(), ui::danger()))
            } else if doc.status.dirty {
                Some(("Unsaved changes".to_owned(), ui::warning()))
            } else {
                doc.status.saved.as_ref().map(|saved| {
                    (
                        format!("Saved by {} {}", saved.name, ago(saved.at)),
                        ui::faint(),
                    )
                })
            };
            if let Some((text, tone)) = saved {
                bar = bar.child(div().text_color(tone).child(text));
            }
            if !doc.can_edit {
                bar = bar.child(item("Read only".into()));
            }
            if let Some(notice) = &self.notice {
                bar = bar.child(div().text_color(ui::danger()).child(notice.clone()));
            }
            let (line, column) = editor.position();
            let chosen = editor.selected_chars();
            bar = bar
                .child(div().flex_1())
                .child(item(if chosen > 0 {
                    format!("Ln {line}, Col {column} ({chosen} selected)")
                } else {
                    format!("Ln {line}, Col {column}")
                }))
                .child(item(if editor.uses_tabs() {
                    "Tabs".into()
                } else {
                    "Spaces: 4".into()
                }))
                .child(item(if doc.eol == "crlf" {
                    "CRLF".into()
                } else {
                    "LF".into()
                }))
                .child(item(editor.language().into()));
            if editor.editable() {
                let on = self.ai_choice == Some(true);
                let label = match (on, editor.ai_note, editor.ai_left) {
                    (false, _, _) => "AI off".to_owned(),
                    (true, Some("limit"), _) => "AI limit reached".to_owned(),
                    (true, Some(_), _) => "AI paused".to_owned(),
                    (true, None, Some(left)) => format!("AI on, {left} left"),
                    (true, None, None) => "AI on".to_owned(),
                };
                bar = bar.child(
                    div()
                        .id("ai-switch")
                        .h(px(20.))
                        .px(px(6.))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .rounded(px(4.))
                        .cursor_pointer()
                        .text_color(if on { ui::secondary() } else { ui::faint() })
                        .hover(|style| style.bg(ui::hover()).text_color(ui::text()))
                        .child(ui::icon(
                            "sparkles",
                            13.,
                            if on { ui::mint() } else { ui::faint() },
                        ))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| this.choose_ai(!on, cx))),
                );
            }
        }
        bar.into_any_element()
    }
}

fn section_label(text: &'static str) -> gpui::Div {
    div()
        .px(px(16.))
        .h(px(24.))
        .flex()
        .items_center()
        .text_size(px(11.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(ui::label())
        .child(text)
}

/// Tooltip view.
struct Tip(&'static str);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .rounded(px(6.))
            .bg(ui::popover())
            .border_1()
            .border_color(ui::border())
            .text_size(px(12.))
            .text_color(ui::text())
            .font_family("Geist")
            .child(self.0)
    }
}

impl Render for Companion {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .key_context("Companion")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::save))
            .on_action(cx.listener(Self::sign_out))
            .on_action(cx.listener(Self::close_file_action))
            .on_action(cx.listener(Self::check_for_updates_action))
            .on_action(cx.listener(Self::reload_script))
            .on_action(cx.listener(Self::toggle_console))
            .on_action(cx.listener(Self::new_file))
            .on_action(cx.listener(Self::new_folder))
            .on_action(cx.listener(Self::show_console_action))
            // A file dragged over any part of the window brings the window to the front, so the
            // rest of it, the file tree included, is within reach of the drag.
            .drag_over::<ExternalPaths>(|style, _, window, _| {
                window.activate_window();
                style
            })
            .size_full()
            .bg(ui::canvas())
            .font_family("Geist")
            .text_color(ui::text());
        if let Some(form) = &self.sign_in {
            return root
                .child(self.render_sign_in(form, window, cx))
                .into_any_element();
        }
        root.flex()
            .child(self.render_sidebar(cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .map(|main| {
                        if self.view == View::Console && self.server.is_some() {
                            main.child(self.render_console_page(window, cx))
                        } else if self.view == View::Settings {
                            main.child(self.render_settings(window, cx))
                        } else {
                            main.child(self.render_tab_bar(window, cx))
                                .child(self.render_body(cx))
                                .children(self.render_report(cx))
                                .children(self.render_console(cx))
                                .child(self.render_status(cx))
                        }
                    }),
            )
            .children(self.render_row_menu(cx))
            .children(self.render_confirm_delete(cx))
            .into_any_element()
    }
}

#[cfg(feature = "demo")]
impl Companion {
    pub fn demo_seed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use crate::editor::Peer;
        let screen = crate::demo::screen();
        let server = |name: &str, id: &str| ServerInfo {
            identifier: id.into(),
            name: name.into(),
            memory_mb: 4096,
            disk_mb: 20480,
            cpu: 200,
        };
        self.servers = vec![
            server("PixelSMP", "1a2b3c4d"),
            server("NovaNetwork", "9f8e7d6c"),
            server("SkyblockLab", "5e6f7a8b"),
        ];
        self.api = Some(Api::new("http://127.0.0.1:9", "demo"));
        if screen == "servers" {
            return;
        }
        self.server = Some(self.servers[0].clone());
        self.conn = Conn::Live;
        self.view = View::Files;
        self.console_conn = ConsoleConn::Connected;
        self.console_lines = crate::demo::CONSOLE.lines().map(str::to_owned).collect();
        self.set_state(ServerState::Running, cx);
        for i in 0..60u64 {
            let wave = ((i as f64) / 6.).sin();
            self.on_stats(crate::api::Stats {
                memory_bytes: (2_300_000_000. + 250_000_000. * wave + i as f64 * 4_000_000.) as u64,
                cpu: 38. + 22. * wave + if i % 17 == 0 { 70. } else { 0. },
                disk_bytes: 3_600_000_000,
                rx_bytes: i * 180_000,
                tx_bytes: i * 1_250_000,
                uptime_ms: 8_040_000 + i * 1000,
            });
        }
        if let Some(usage) = self.usage.as_mut() {
            usage.demo_rates(181_000., 1_270_000.);
        }
        let entry = |name: &str, is_file: bool| FileEntry {
            name: name.into(),
            is_file,
            size: 1200,
        };
        let dir = |entries: Vec<FileEntry>| DirState {
            entries,
            ..DirState::default()
        };
        let root = dir(vec![
            entry("cache", false),
            entry("logs", false),
            entry("plugins", false),
            entry("world", false),
            entry("banned-players.json", true),
            entry("bukkit.yml", true),
            entry("eula.txt", true),
            entry("paper.jar", true),
            entry("server.properties", true),
            entry("spigot.yml", true),
        ]);
        let plugins = dir(vec![
            entry("Skript", false),
            entry("LuckPerms", false),
            entry("EssentialsX.jar", true),
            entry("Skript.jar", true),
        ]);
        let skript = dir(vec![entry("scripts", false), entry("config.sk", true)]);
        let scripts = dir(vec![
            entry("economy.sk", true),
            entry("kits.sk", true),
            entry("welcome.sk", true),
        ]);
        self.dirs.insert("/".into(), root);
        self.dirs.insert("/plugins".into(), plugins);
        self.dirs.insert("/plugins/Skript".into(), skript);
        self.dirs.insert("/plugins/Skript/scripts".into(), scripts);
        for dir in [
            "/",
            "/plugins",
            "/plugins/Skript",
            "/plugins/Skript/scripts",
        ] {
            self.expanded.insert(dir.into());
        }
        let path = "/plugins/Skript/scripts/kits.sk";
        let person = |conn: &str, name: &str, colour: u8, at: Option<&str>| Person {
            conn: conn.into(),
            who: conn.into(),
            name: name.into(),
            uuid: None,
            colour,
            path: at.map(str::to_owned),
        };
        self.you = Some(person("1", "Kestrel_Dev", 0, Some(path)));
        self.people = vec![
            self.you.clone().unwrap(),
            person("2", "MossyPickaxe", 1, Some(path)),
            person("3", "Lumi_Fox", 3, Some("/server.properties")),
        ];
        self.ai_choice = if screen == "ask" { None } else { Some(true) };
        if screen == "empty" {
            return;
        }
        let doc = LiveDoc::demo(1, path, crate::demo::SCRIPT);
        let text = crate::demo::SCRIPT;
        let cursor = match screen.as_str() {
            "suggest" => text.find("give player 16 bread").unwrap() + "giv".len(),
            "ghost" => {
                text.find("give player 1 iron pickaxe").unwrap()
                    + "give player 1 iron pickaxe".len()
            }
            _ => text.find("send \"{@prefix} &aEnjoy").unwrap() + 8,
        };
        let peer_at = text.find("loop all players").unwrap() + 9;
        let people = self.people.clone();
        let ai = Ai {
            api: self.api.clone().unwrap(),
            server: "1a2b3c4d".into(),
            enabled: true,
        };
        self.editor.update(cx, |editor, cx| {
            editor.open(doc, Socket::detached(), cx);
            editor.set_people(people, cx);
            editor.set_ai(Some(ai), cx);
            editor.demo(
                cursor,
                vec![Peer {
                    name: "MossyPickaxe".into(),
                    colour: COLOURS[1],
                    head: peer_at,
                    anchor: peer_at - 9,
                }],
                &screen,
                cx,
            );
        });
        if screen == "dirty" || screen == "ghost" {
            self.editor.update(cx, |editor, _| {
                if let Some(doc) = editor.doc.as_mut() {
                    doc.status.dirty = true;
                }
            });
        } else {
            self.editor.update(cx, |editor, _| {
                if let Some(doc) = editor.doc.as_mut() {
                    doc.status.saved = Some(crate::live::Saved {
                        name: "MossyPickaxe".into(),
                        at: now_ms() - 120_000,
                    });
                }
            });
        }
        match screen.as_str() {
            "report" => {
                let mut collector = reload::Collector::new("kits.sk");
                let mut outcome = None;
                for line in crate::demo::RELOAD.lines() {
                    outcome = outcome.or(collector.push(line));
                }
                self.reloads
                    .insert(path.into(), ReloadRun::Done(outcome.expect("demo reload")));
                self.report_open = true;
                let marks = self.marks_for(path);
                self.editor
                    .update(cx, |editor, cx| editor.set_marks(marks, cx));
            }
            "page" => {
                self.view = View::Console;
                self.page_scroll.scroll_to_bottom();
                self.console_field.update(cx, |field, cx| {
                    field.set("say Restarting in 5 minutes", 27..27, cx)
                });
            }
            "queued" => {
                self.view = View::Console;
                self.set_state(ServerState::Offline, cx);
                self.samples.clear();
                self.console_lines.clear();
                self.queued = Some(QueuedStart {
                    queued: true,
                    cancellable: true,
                    position: Some(3),
                    message: "Your server is number 3 in the startup queue.".into(),
                    priority: Some("Ultra".into()),
                });
            }
            "stopping" => {
                self.view = View::Console;
                self.set_state(ServerState::Stopping, cx);
                self.kill_armed = Some(std::time::Instant::now() + Duration::from_secs(600));
                self.power_notice = Some(
                    "You already have a restart in progress on SkyblockLab. Wait for it to finish."
                        .into(),
                );
                self.page_scroll.scroll_to_bottom();
            }
            "console" => {
                self.console_open = true;
                self.console_scroll.scroll_to_bottom();
                self.console_field
                    .update(cx, |field, cx| field.set("sk reload kits", 14..14, cx));
            }
            "menu" => {
                self.row_menu = Some(RowMenu {
                    path: "/plugins/Skript/scripts".into(),
                    is_file: false,
                    at: gpui::point(px(150.), px(392.)),
                });
                self.tree_edit = Some(TreeEdit::Rename {
                    path: "/plugins/Skript/scripts/economy.sk".into(),
                });
                self.tree_field
                    .update(cx, |field, cx| field.set("economy.sk", 0..7, cx));
                window.focus(&self.tree_field.focus_handle(cx), cx);
            }
            "delete" => self.confirm_delete = Some("/plugins/Skript/scripts/welcome.sk".into()),
            "settings" => {
                self.mcp_on = Some(true);
                self.start_mcp();
                self.view = View::Settings;
            }
            _ => {}
        }
    }
}
