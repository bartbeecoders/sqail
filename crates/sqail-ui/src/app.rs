//! The application: state, message handling, layout and shortcuts.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use egui::{Align, Color32, Layout, RichText};
use futures::StreamExt;
use sqail_client::proto::{
    Connection, Engine, QueryEvent, QueryRequest, ServiceInfo, SessionInfo, TestResult,
};
use sqail_client::{Client, On, Target, Trust};
use uuid::Uuid;

use crate::commands::Command;
use crate::dialogs::{ConnForm, Dialog, WelcomeForm};
use crate::editor::{EditorAction, SqlDrop, Tab};
use crate::grid::StopClick;
use crate::local_service::{self, Provisioned};
use crate::results::{Run, StopSignal};
use crate::schema::{SchemaMsg, SchemaTree};
use crate::secrets;
use crate::settings::{ServiceProfile, Settings, ThemePref};
use crate::theme;
use crate::worker::Worker;

/// Marks a pinned tab (in place of its close button).
const PIN: &str = "⚑";

/// What a click in the tab strip asks for (applied after drawing).
enum TabEvent {
    Select(usize),
    Close(usize),
    Pin(usize, bool),
    New,
    ToggleRow,
    StartRename(usize),
    /// The rename of the tab with this id ended, with the new name unless it
    /// was cancelled.
    Renamed(u64, Option<String>),
    /// A schema object from the sidebar was dropped on the strip.
    Drop(std::sync::Arc<SqlDrop>),
}

/// What the tab strip works with while it is drawn.
struct TabStrip {
    events: Vec<TabEvent>,
    rename: Option<TabRename>,
    /// Scroll the active tab into view.
    reveal: bool,
}

/// A tab being renamed in place.
struct TabRename {
    /// The tab's id.
    tab: u64,
    text: String,
    /// Focus the field and select its text on the next frame.
    focus: bool,
}

/// The rename field in a tab. Enter or clicking elsewhere saves, Esc cancels:
/// returns the new name (`None` when cancelled) once it is done.
fn tab_rename_field(ui: &mut egui::Ui, r: &mut TabRename, max: f32) -> Option<Option<String>> {
    let id = egui::Id::unique("tab_rename");
    let mut out = egui::TextEdit::singleline(&mut r.text)
        .id(id)
        .desired_width(180.0f32.min(max - 100.0).max(60.0))
        .show(ui);
    if r.focus {
        r.focus = false;
        out.response.request_focus();
        let all = egui::text::CCursorRange::two(
            egui::text::CCursor::new(0),
            egui::text::CCursor::new(r.text.chars().count()),
        );
        out.state.cursor.set_char_range(Some(all));
        out.state.store(ui.ctx(), id);
        return None;
    }
    if !out.response.lost_focus() {
        return None;
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        return Some(None);
    }
    Some(Some(r.text.clone()))
}

/// Break items of these widths, `gap` apart, into rows of at most `avail`.
/// An item wider than that gets a row of its own.
fn wrap_rows(widths: &[f32], avail: f32, gap: f32) -> Vec<std::ops::Range<usize>> {
    let mut rows = Vec::new();
    let (mut start, mut x) = (0, 0.0);
    for (i, w) in widths.iter().enumerate() {
        // Half a point of slack for rounding.
        if i > start && x + w > avail + 0.5 {
            rows.push(start..i);
            (start, x) = (i, 0.0);
        }
        x += w + gap;
    }
    if start < widths.len() {
        rows.push(start..widths.len());
    }
    rows
}

/// Width of a collapsed side panel.
const RAIL_WIDTH: f32 = 28.0;

/// Everything background tasks report back.
pub enum Msg {
    Connected {
        url: String,
        generation: u64,
        /// The stored token and where it came from; `None` when there is none.
        token: Option<(String, secrets::Store)>,
        result: Result<(Client, ServiceInfo), sqail_client::Error>,
    },
    /// The token of a new service was stored (or not).
    TokenSaved {
        profile: ServiceProfile,
        result: Result<secrets::Store, String>,
    },
    Connections(Result<Vec<Connection>, String>),
    /// What a request of the current client showed about the service, sent
    /// when it changes (service gone, token rejected, answering again).
    ServiceReach {
        generation: u64,
        reach: sqail_client::Reach,
    },
    Probed(Result<(String, sqail_client::proto::Health), String>),
    Provisioned(Result<Provisioned, String>),
    /// A connection test of the form with this nonce.
    ConnTested {
        form: u64,
        result: Result<TestResult, String>,
    },
    /// A PEM chosen for the connection form with this nonce. `None` when the
    /// file dialog is cancelled.
    ConnCertPicked {
        form: u64,
        kind: crate::dialogs::PgCertKind,
        result: Option<Result<(String, String), String>>,
    },
    /// The browser sign-in of the connection form with this nonce ended.
    EntraSignedIn {
        form: u64,
        client_id: String,
        result: Result<sqail_client::entra::SignedIn, String>,
    },
    ConnDatabases(String, Result<Vec<String>, String>),
    ConnSaved(Result<Connection, String>),
    ConnDeleted(Result<Uuid, String>),
    /// Renames and moves in the connection tree are saved; the failures.
    TreeSaved(Vec<String>),
    /// Databases found in Azure with the identity of connection `source`.
    AzureDiscovered {
        source: Uuid,
        result: Result<sqail_client::proto::AzureDiscovery, String>,
    },
    /// Connections created from discovered databases, and the failures.
    AzureAdded {
        added: usize,
        errors: Vec<String>,
    },
    SessionOpened {
        tab: u64,
        run: u64,
        connection: Uuid,
        session: SessionInfo,
    },
    Query {
        tab: u64,
        run: u64,
        event: QueryEvent,
    },
    QueryFailed {
        tab: u64,
        run: u64,
        error: String,
        /// The tab's session is gone on the service (404, or 409 "lost"), and
        /// with it any open transaction.
        session_gone: bool,
    },
    /// A background export on the tab's session finished.
    SessionFree {
        tab: u64,
    },
    Schema(SchemaMsg),
    OpenInTab {
        connection: Uuid,
        title: String,
        text: String,
        run: bool,
    },
    FileOpened(Result<(PathBuf, String, crate::textfile::FileFormat), String>),
    FileSaved {
        tab: u64,
        /// The path and the text written to it.
        result: Result<(PathBuf, String), String>,
        /// Saved from the “Unsaved changes” prompt: close the tab now.
        close: bool,
    },
    Notice {
        text: String,
        error: bool,
    },
    /// Progress of an AI assistant turn.
    Assistant {
        run: u64,
        update: crate::assistant::Update,
    },
    /// Whether the credential store has the assistant's API key `name`.
    AssistantKey {
        name: String,
        state: crate::settings_ui::KeyState,
    },
    ImportPicked {
        conn: Uuid,
        schema: String,
        table: String,
        path: PathBuf,
    },
    ImportColumns(Result<Vec<sqail_client::proto::ColumnInfo>, String>),
    ImportProgress(u64),
    ImportDone(Result<u64, String>),
    EditReady {
        tab: u64,
        run: u64,
        result: usize,
        state: Result<Box<crate::editing::EditState>, String>,
    },
    EditsApplied {
        tab: u64,
        result: Result<usize, String>,
    },
    Plan {
        tab: u64,
        run: u64,
        result: Result<sqail_client::proto::Plan, String>,
    },
    DesignerLoaded {
        id: u64,
        result: Result<Box<crate::designer::Loaded>, String>,
    },
    DesignerApplied {
        id: u64,
        result: Result<(), String>,
    },
    TableDropped {
        conn: Uuid,
        schema: String,
        table: String,
        result: Result<(), String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceStatus {
    /// No service configured yet.
    Unconfigured,
    Connecting,
    Connected,
    Failed(String),
}

pub struct Service {
    pub profile: Option<ServiceProfile>,
    pub client: Option<Client>,
    pub info: Option<ServiceInfo>,
    pub status: ServiceStatus,
    pub connections: Vec<Connection>,
    pub token_store: Option<secrets::Store>,
    /// The token the client uses, loaded once per connect (off the UI
    /// thread) for those that need it again (the AI assistant).
    pub token: Option<String>,
    /// Counts connects, so reports from an older client are ignored.
    pub generation: u64,
}

impl Service {
    pub fn connection(&self, id: Uuid) -> Option<&Connection> {
        self.connections.iter().find(|c| c.id == id)
    }
}

pub struct SqailApp {
    pub settings: Settings,
    pub worker: Worker,
    pub service: Service,
    pub tabs: Vec<Tab>,
    pub active: usize,
    next_tab: u64,
    next_run: u64,
    pub schema: SchemaTree,
    pub dialog: Dialog,
    notice: Option<(String, bool, Instant)>,
    /// Value shown in the cell viewer window: (title, text).
    pub viewer: Option<(String, String)>,
    pub history: crate::local::History,
    pub snippets: crate::local::Snippets,
    pub sidebar: crate::sidebar::View,
    pub history_filter: String,
    /// The filtered history list, kept between frames.
    pub history_view: crate::sidebar::HistoryView,
    pub snippet_filter: String,
    /// What autosave last handed to the writer, and how many it handed.
    saved_workspace: crate::local::WorkspaceSnapshot,
    workspace_seq: u64,
    workspace_writer: crate::local::WorkspaceWriter,
    workspace_checked: Instant,
    pub keymap: crate::commands::Keymap,
    /// Set once the user confirmed quitting despite open transactions.
    pub allow_close: bool,
    pub palette: Option<crate::palette::Palette>,
    pub assistant: crate::assistant::Assistant,
    pub designers: crate::designer::Designers,
    /// With the Omarchy theme: when its colours were last read, and checked.
    omarchy_seen: Option<std::time::SystemTime>,
    theme_checked: Instant,
    /// The keyboard focus at the end of the last frame, and whether it was
    /// a text field. egui drops a text field's focus on Esc before the frame
    /// runs, so shortcuts look at this instead.
    focus_seen: (Option<egui::Id>, bool),
    tab_rename: Option<TabRename>,
    /// The tab last scrolled into view in the tab strip.
    revealed_tab: Option<u64>,
}

impl SqailApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install(&cc.egui_ctx);
        let (settings, settings_error) = Settings::load();
        crate::assistant::sweep_stale_conversations();
        let (snippets, snippets_error) = crate::local::Snippets::load();
        let theme_error = theme::apply(&cc.egui_ctx, settings.theme).err();
        // The UI scale is a setting; egui's own Ctrl+0 would bypass it.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        cc.egui_ctx.set_zoom_factor(settings.ui_scale);
        let mut app = Self {
            worker: Worker::new(cc.egui_ctx.clone()),
            service: Service {
                profile: None,
                client: None,
                info: None,
                status: ServiceStatus::Unconfigured,
                connections: Vec::new(),
                token_store: None,
                token: None,
                generation: 0,
            },
            tabs: Vec::new(),
            active: 0,
            next_tab: 1,
            next_run: 1,
            schema: SchemaTree::default(),
            dialog: Dialog::None,
            notice: None,
            viewer: None,
            history: crate::local::History::load(),
            snippets,
            sidebar: Default::default(),
            history_filter: String::new(),
            history_view: Default::default(),
            snippet_filter: String::new(),
            saved_workspace: Default::default(),
            workspace_seq: 0,
            workspace_writer: Default::default(),
            workspace_checked: Instant::now(),
            keymap: crate::commands::Keymap::load(),
            allow_close: false,
            palette: None,
            assistant: Default::default(),
            designers: Default::default(),
            omarchy_seen: theme::omarchy_stamp(),
            theme_checked: Instant::now(),
            focus_seen: (None, false),
            tab_rename: None,
            revealed_tab: None,
            settings,
        };
        let workspace_error = app.restore_workspace();
        if let Some(w) = app.keymap.warnings.first().cloned() {
            app.notify(w, true);
        }
        if let Some(e) = theme_error {
            app.notify(e, true);
        }
        // Damaged local files were set aside, not lost: say so (last, so no
        // other notice hides it).
        let damaged: Vec<&str> = [&settings_error, &workspace_error, &snippets_error]
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect();
        if !damaged.is_empty() {
            app.notify(damaged.join(" · "), true);
        }
        match app.settings.active().cloned() {
            Some(profile) => app.connect(profile),
            None => {
                let mut form = WelcomeForm {
                    error: settings_error.map(|e| {
                        format!(
                            "{e}. Your services are in that file: fix it and rename it back \
                             to settings.toml, or set up a service again here."
                        )
                    }),
                    ..Default::default()
                };
                // Development convenience (scripts/dev.sh): skip the first-run
                // choice and set up the local service directly.
                if std::env::var_os("SQAIL_AUTO_LOCAL").is_some()
                    && local_service::find_binary().is_some()
                {
                    form.busy = true;
                    app.worker.run(async {
                        Msg::Provisioned(
                            local_service::provision()
                                .await
                                .map_err(|e| format!("{e:#}")),
                        )
                    });
                }
                app.dialog = Dialog::Welcome(form);
            }
        }
        app
    }

    // ------------------------------------------------------------ service --

    /// Connect to a configured service using its stored token. The token is
    /// read on the worker: the OS credential store may block (unlock prompt).
    pub fn connect(&mut self, profile: ServiceProfile) {
        self.service.profile = Some(profile.clone());
        self.service.token_store = None;
        self.service.token = None;
        self.service.client = None;
        self.service.status = ServiceStatus::Connecting;
        self.service.generation += 1;
        let generation = self.service.generation;
        let sink = self.worker.sink();
        let trust = match &profile.fingerprint {
            Some(fp) => Trust::Pinned(fp.clone()),
            None => Trust::System,
        };
        let autostart = profile.local && self.settings.autostart_local;
        let (cert, key) = (profile.client_cert.clone(), profile.client_key.clone());
        let url = profile.url.clone();
        let dir = crate::settings::config_dir();
        self.worker.run(async move {
            let lookup = url.clone();
            let loaded = tokio::task::spawn_blocking(move || secrets::load_token_in(&dir, &lookup))
                .await
                .ok()
                .flatten();
            let Some((token, store)) = loaded else {
                return Msg::Connected {
                    url,
                    generation,
                    token: None,
                    result: Err(sqail_client::Error::Config(
                        "no token stored for this service".into(),
                    )),
                };
            };
            if autostart && let Err(e) = local_service::ensure_running(&url).await {
                tracing::warn!(error = %e, "could not start the local service");
            }
            let result = async {
                let identity = match (&cert, &key) {
                    (Some(c), Some(k)) => Some(sqail_client::Identity::from_files(c, k)?),
                    _ => None,
                };
                let client = Client::new(&Target {
                    url: url.clone(),
                    token: token.clone(),
                    trust,
                    identity,
                })?
                .observe(reach_reporter(sink, generation));
                let info = client.info().await?;
                Ok((client, info))
            }
            .await;
            Msg::Connected {
                url,
                generation,
                token: Some((token, store)),
                result,
            }
        });
    }

    pub fn refresh_connections(&mut self) {
        let Some(client) = self.service.client.clone() else {
            return;
        };
        self.worker.run(async move {
            Msg::Connections(client.connections().await.map_err(|e| e.to_string()))
        });
    }

    /// Store a new service (token → credential store, on the worker) and
    /// connect to it.
    pub fn adopt_service(&mut self, profile: ServiceProfile, token: &str) {
        if let Dialog::Welcome(form) = &mut self.dialog {
            form.busy = true;
            form.error = None;
        }
        let dir = crate::settings::config_dir();
        let token = token.to_string();
        self.worker.run(async move {
            let url = profile.url.clone();
            let result = tokio::task::spawn_blocking(move || {
                secrets::save_token_in(&dir, &url, &token).map_err(|e| e.to_string())
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            Msg::TokenSaved { profile, result }
        });
    }

    fn token_saved(&mut self, profile: ServiceProfile, result: Result<secrets::Store, String>) {
        match result {
            Ok(store) => {
                if store == secrets::Store::File {
                    self.notify("No OS credential store found: the token is saved in tokens.toml (owner-only).", false);
                }
                self.settings.upsert_service(profile.clone());
                self.settings.save();
                self.dialog = Dialog::None;
                self.connect(profile);
            }
            Err(e) => {
                let e = format!("Could not store the token: {e}");
                match &mut self.dialog {
                    Dialog::Welcome(form) => {
                        form.busy = false;
                        form.error = Some(e);
                    }
                    _ => self.notify(e, true),
                }
            }
        }
    }

    /// A request found the service gone, the token rejected, or the service
    /// answering again: keep the status bar honest.
    fn service_reach(&mut self, generation: u64, reach: sqail_client::Reach) {
        use sqail_client::Reach;
        // Reports of an older client, or before this one connected.
        if generation != self.service.generation || self.service.client.is_none() {
            return;
        }
        match reach {
            Reach::Answered => {
                if matches!(self.service.status, ServiceStatus::Failed(_)) {
                    self.service.status = ServiceStatus::Connected;
                    self.refresh_connections();
                }
            }
            Reach::Unreachable(e) => self.service.status = ServiceStatus::Failed(e),
            Reach::Unauthorized(e) => {
                self.service.status = ServiceStatus::Failed(e.clone());
                let url = self.service.profile.as_ref().map(|p| p.url.clone());
                match (&self.dialog, url) {
                    // Back to the token prompt, unless the user is busy in a
                    // dialog: then the status bar and a notice say it.
                    (Dialog::None, Some(url)) => {
                        let mut form = WelcomeForm::for_url(&url);
                        form.error = Some(format!(
                            "The service no longer accepts the token ({e}). Enter a new one."
                        ));
                        self.dialog = Dialog::Welcome(form);
                    }
                    _ => self.notify(
                        format!("The service no longer accepts the token: {e}"),
                        true,
                    ),
                }
            }
        }
    }

    pub fn forget_service(&mut self) {
        if let Some(p) = self.service.profile.take() {
            let (dir, url) = (crate::settings::config_dir(), p.url.clone());
            self.worker.detach(async move {
                let _ =
                    tokio::task::spawn_blocking(move || secrets::delete_token_in(&dir, &url)).await;
            });
            self.settings.services.retain(|s| s.url != p.url);
            self.settings.active_service = None;
            self.settings.save();
        }
        self.service.client = None;
        self.service.token = None;
        self.service.info = None;
        self.service.connections.clear();
        self.service.status = ServiceStatus::Unconfigured;
        self.dialog = Dialog::Welcome(WelcomeForm::default());
    }

    // ---------------------------------------------------------- workspace --

    /// Reopen the saved tabs. Returns why `workspace.json` could not be read
    /// (it is then kept as `workspace.json.bad`, not overwritten).
    fn restore_workspace(&mut self) -> Option<String> {
        let (ws, error) = match crate::local::Workspace::load() {
            Ok(ws) => (ws.filter(|w| !w.tabs.is_empty()), None),
            Err(e) => (None, Some(e)),
        };
        let Some(ws) = ws else {
            self.new_tab(None);
            return error;
        };
        for saved in &ws.tabs {
            let id = self.next_tab;
            self.next_tab += 1;
            self.tabs.push(Tab::restore(id, saved));
        }
        self.active = ws.active.min(self.tabs.len() - 1);
        // Pinned tabs first, whatever order the file has.
        let active = self.tabs[self.active].id;
        self.tabs.sort_by_key(|t| !t.pinned);
        self.active = self.tab_index(active).unwrap_or(0);
        self.saved_workspace = self.workspace_snapshot().0;
        None
    }

    /// Where the tab with id `id` is now (tabs move and close).
    pub fn tab_index(&self, id: u64) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Pin or unpin a tab. Pinned tabs stay together at the start: a newly
    /// pinned tab goes last among them, an unpinned one first after them.
    pub fn set_pinned(&mut self, idx: usize, pinned: bool) {
        if idx >= self.tabs.len() || self.tabs[idx].pinned == pinned {
            return;
        }
        let active = self.tabs[self.active].id;
        let mut tab = self.tabs.remove(idx);
        tab.pinned = pinned;
        let at = self.tabs.iter().filter(|t| t.pinned).count();
        self.tabs.insert(at, tab);
        self.active = self.tab_index(active).unwrap_or(0);
    }

    /// Edit the name of tab `idx` in the tab strip.
    pub fn start_tab_rename(&mut self, idx: usize) {
        if let Some(t) = self.tabs.get(idx) {
            self.tab_rename = Some(TabRename {
                tab: t.id,
                text: t.title.clone(),
                focus: true,
            });
        }
    }

    pub fn workspace(&self) -> crate::local::Workspace {
        crate::local::Workspace {
            tabs: self.tabs.iter().map(Tab::snapshot).collect(),
            active: self.active,
        }
    }

    /// The open tabs, sharing the text of every tab that did not change
    /// since the last snapshot; and whether anything changed.
    fn workspace_snapshot(&self) -> (crate::local::WorkspaceSnapshot, bool) {
        use std::sync::Arc;
        let last = &self.saved_workspace;
        let mut changed = last.tabs.len() != self.tabs.len() || last.active != self.active;
        let tabs = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let prev = last.tabs.get(i);
                // A memcmp, and a copy only of the tab that changed.
                let text = match prev {
                    Some(p) if *p.text == *t.text => p.text.clone(),
                    _ => Arc::from(t.text.as_str()),
                };
                let snap = crate::local::TabSnapshot {
                    title: t.title.clone(),
                    path: t.path.clone(),
                    text,
                    connection: t.connection,
                    cursor: t.cursor.primary.index.0,
                    pinned: t.pinned,
                    format: t.path.as_ref().map(|_| t.format),
                };
                // Same text `Arc`s compare by pointer.
                changed |= prev != Some(&snap);
                snap
            })
            .collect();
        let ws = crate::local::WorkspaceSnapshot {
            tabs,
            active: self.active,
        };
        (ws, changed)
    }

    /// Persist open tabs when they changed (checked about once a second).
    /// The file is serialised and written on the worker; only when quitting
    /// (`force`) is it written here.
    fn autosave_workspace(&mut self, force: bool) {
        if !force && self.workspace_checked.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.workspace_checked = Instant::now();
        let (ws, changed) = self.workspace_snapshot();
        if !changed && !(force && self.workspace_seq > 0) {
            return;
        }
        self.saved_workspace = ws.clone();
        self.workspace_seq += 1;
        let (seq, writer, path) = (
            self.workspace_seq,
            self.workspace_writer.clone(),
            crate::local::Workspace::path(),
        );
        if force {
            writer.write(&path, &ws, seq);
        } else {
            self.worker.detach(async move {
                let _ = tokio::task::spawn_blocking(move || writer.write(&path, &ws, seq)).await;
            });
        }
    }

    /// SQL for "save as snippet": the selection, else the statement at the
    /// cursor, else the whole tab.
    pub fn current_sql_for_snippet(&self) -> String {
        let Some(tab) = self.tabs.get(self.active) else {
            return String::new();
        };
        let sql = tab.current_sql(self.engine_of(tab.connection));
        if sql.trim().is_empty() {
            tab.text.clone()
        } else {
            sql
        }
    }

    fn record_history(&mut self, tab_id: u64) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        let Some(run) = tab.run.as_ref() else { return };
        let connection_name = tab
            .connection
            .and_then(|c| self.service.connection(c))
            .map(|c| c.name.clone())
            .unwrap_or_default();
        let entry = crate::local::HistoryEntry {
            at: crate::local::now_secs(),
            connection: tab.connection,
            connection_name,
            sql: run.sql.clone(),
            duration_ms: run.elapsed().as_millis() as u64,
            rows: run.total_rows() as u64,
            outcome: if run.cancelled {
                crate::local::Outcome::Cancelled
            } else if run.failed {
                crate::local::Outcome::Failed
            } else {
                crate::local::Outcome::Ok
            },
        };
        self.history.push(entry);
    }

    /// Switch to `pref` and save it. An unavailable Omarchy theme is
    /// reported, and the system theme shows meanwhile.
    pub fn set_theme(&mut self, ctx: &egui::Context, pref: ThemePref) {
        self.settings.theme = pref;
        self.settings.save();
        self.omarchy_seen = theme::omarchy_stamp();
        if let Err(e) = theme::apply(ctx, pref) {
            self.notify(e, true);
        }
    }

    pub fn set_ui_scale(&mut self, ctx: &egui::Context, scale: f32) {
        self.settings.ui_scale = scale.clamp(0.75, 2.0);
        self.settings.save();
        ctx.set_zoom_factor(self.settings.ui_scale);
    }

    /// Follow Omarchy theme switches (`omarchy theme set`) while running.
    fn follow_omarchy(&mut self, ctx: &egui::Context) {
        if self.settings.theme != ThemePref::Omarchy
            || self.theme_checked.elapsed() < std::time::Duration::from_secs(2)
        {
            return;
        }
        self.theme_checked = Instant::now();
        let stamp = theme::omarchy_stamp();
        if stamp.is_some() && stamp != self.omarchy_seen {
            self.omarchy_seen = stamp;
            // A failure here is a half-written theme; the next check retries.
            let _ = theme::apply(ctx, ThemePref::Omarchy);
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(2));
    }

    pub fn notify(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some((text.into(), error, Instant::now()));
    }

    // --------------------------------------------------------------- tabs --

    pub fn new_tab(&mut self, connection: Option<Uuid>) -> usize {
        let connection =
            connection.or_else(|| self.tabs.get(self.active).and_then(|t| t.connection));
        let id = self.next_tab;
        self.next_tab += 1;
        self.tabs
            .push(Tab::new(id, format!("Query {id}"), connection));
        self.active = self.tabs.len() - 1;
        self.active
    }

    pub fn open_text_tab(&mut self, connection: Uuid, title: String, text: String) -> usize {
        let idx = self.new_tab(Some(connection));
        let tab = &mut self.tabs[idx];
        tab.title = title;
        tab.text = text;
        idx
    }

    pub fn request_close_tab(&mut self, idx: usize) {
        let id = self.tabs[idx].id;
        if self.tabs[idx].in_transaction {
            self.dialog = Dialog::ConfirmCloseTransaction(Some(id));
        } else if self.tabs[idx].is_dirty() && self.settings.confirm_close_tab {
            self.dialog = Dialog::ConfirmClose(id);
        } else {
            self.close_tab(idx);
        }
    }

    pub fn close_tab(&mut self, idx: usize) {
        if idx >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(idx);
        if let Some(run) = tab.run.as_ref().filter(|r| r.running) {
            self.cancel_query(run.query_id);
        }
        if let (Some(client), Some((_, session))) = (self.service.client.clone(), tab.session) {
            self.worker.detach(async move {
                let _ = client.close_session(session).await;
            });
        }
        if self.tabs.is_empty() {
            self.new_tab(tab.connection);
        }
        self.active = self.active.min(self.tabs.len() - 1);
    }

    /// Bind tab `idx` to `connection`. Sessions are per connection, so the
    /// old one is closed; with an open transaction this asks first.
    pub fn set_connection(&mut self, idx: usize, connection: Option<Uuid>) {
        let Some(tab) = self.tabs.get_mut(idx) else {
            return;
        };
        if tab.connection == connection {
            return;
        }
        if tab.in_transaction {
            self.dialog = Dialog::ConfirmSwitchTransaction(tab.id, connection);
            return;
        }
        tab.connection = connection;
        let session = tab.session.take();
        if let (Some(client), Some((_, session))) = (self.service.client.clone(), session) {
            self.worker.detach(async move {
                let _ = client.close_session(session).await;
            });
        }
    }

    /// Cancel every running query and close every tab's session, which rolls
    /// back open transactions. Waits at most `timeout`; used when quitting.
    pub fn close_sessions(&mut self, timeout: Duration) {
        let Some(client) = self.service.client.clone() else {
            return;
        };
        let mut queries = Vec::new();
        let mut sessions = Vec::new();
        for tab in &mut self.tabs {
            if let Some(run) = tab.run.as_ref().filter(|r| r.running) {
                queries.extend(run.query_id);
            }
            sessions.extend(tab.session.take().map(|(_, s)| s));
            tab.in_transaction = false;
        }
        if queries.is_empty() && sessions.is_empty() {
            return;
        }
        self.worker.block_on(timeout, async move {
            futures::future::join_all(queries.into_iter().map(|q| client.cancel(q))).await;
            futures::future::join_all(sessions.into_iter().map(|s| client.close_session(s))).await;
        });
    }

    pub fn engine_of(&self, conn: Option<Uuid>) -> Option<Engine> {
        conn.and_then(|c| self.service.connection(c))
            .map(|c| c.engine)
    }

    // ------------------------------------------------------------ queries --

    /// Run `sql` in tab `idx`, after asking when it holds statements the user
    /// wants to confirm (see [`crate::sql::confirm`]).
    pub fn run_sql(&mut self, idx: usize, sql: String) {
        if let Some(ask) = self.needs_confirmation(idx, &sql) {
            self.dialog = Dialog::ConfirmRun(Box::new(ask));
            return;
        }
        self.run_confirmed(idx, sql);
    }

    /// What to ask before running `sql` in tab `idx`; `None` to just run it
    /// (or to let the run report why it can't).
    fn needs_confirmation(&self, idx: usize, sql: &str) -> Option<crate::dialogs::ConfirmRun> {
        if !self.settings.confirm_statements || self.service.client.is_none() {
            return None;
        }
        let tab = self.tabs.get(idx)?;
        if tab.session_busy || tab.run.as_ref().is_some_and(|r| r.running) {
            return None;
        }
        let conn = tab.connection.and_then(|c| self.service.connection(c))?;
        let findings = crate::sql::confirm::check(sql, conn.engine, conn.confirm_writes);
        (!findings.is_empty())
            .then(|| crate::dialogs::ConfirmRun::new(tab.id, conn, sql.to_string(), &findings))
    }

    /// Run `sql` in tab `idx` on its session (opened on first use), without
    /// asking.
    pub fn run_confirmed(&mut self, idx: usize, sql: String) {
        let Some(client) = self.service.client.clone() else {
            self.notify("Not connected to a service.", true);
            return;
        };
        let tab = &mut self.tabs[idx];
        let Some(conn) = tab.connection else {
            self.notify("Choose a connection for this tab first.", true);
            return;
        };
        if tab.run.as_ref().is_some_and(|r| r.running) {
            self.notify("A query is already running in this tab.", true);
            return;
        }
        if tab.session_busy {
            self.notify(
                "Wait for the export to finish; it uses this tab's session.",
                true,
            );
            return;
        }
        let sql = sql.trim().to_string();
        if sql.is_empty() {
            return;
        }
        // Manual-commit tabs open a transaction on the first run. BEGIN goes
        // to the session as its own request, so the run (and with it result
        // editing, history and export) only ever holds the user's SQL.
        let begin = (!tab.autocommit && !tab.in_transaction).then(|| {
            match self.service.connection(conn).map(|c| c.engine) {
                Some(Engine::Mssql) => "BEGIN TRANSACTION",
                _ => "BEGIN",
            }
        });
        let tab = &mut self.tabs[idx];
        let run_id = self.next_run;
        self.next_run += 1;
        // Chosen here, so that Stop works before the service has answered.
        let query_id = Uuid::new_v4();
        let mut run = Run::new(run_id, sql.clone());
        run.query_id = Some(query_id);
        let stop = run.stop_signal();
        tab.run = Some(run);
        let session = tab.session.filter(|(c, _)| *c == conn).map(|(_, s)| s);
        let tab_id = tab.id;
        let in_tx = tab.in_transaction;
        if in_tx && session.is_none() {
            // The transaction lived on a session this tab no longer has.
            return self.handle(Msg::QueryFailed {
                tab: tab_id,
                run: run_id,
                error: TRANSACTION_LOST.into(),
                session_gone: true,
            });
        }
        let started = Instant::now();
        let req = QueryRequest {
            sql,
            params: Vec::new(),
            max_rows: Some(self.settings.max_rows),
            timeout_ms: None,
            single_statement: false,
        };
        self.worker.spawn(move |sink| {
            unless_abandoned(stop.clone(), async move {
                let stopped = || *stop.borrow() != StopSignal::Go;
                let not_run = |in_tx: bool| Msg::Query {
                    tab: tab_id,
                    run: run_id,
                    event: QueryEvent::Done {
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        cancelled: true,
                        in_transaction: Some(in_tx),
                    },
                };
                let fail = |error: String| Msg::QueryFailed {
                    tab: tab_id,
                    run: run_id,
                    error,
                    session_gone: false,
                };
                let gone = |e: &sqail_client::Error| Msg::QueryFailed {
                    tab: tab_id,
                    run: run_id,
                    error: if in_tx {
                        TRANSACTION_LOST.into()
                    } else {
                        e.to_string()
                    },
                    session_gone: true,
                };
                let mut session = session;
                // One retry: the session may have expired or lost its connection.
                // Not inside a transaction, though: the service rolled it back
                // with the session, and running the statement on a new session
                // would auto-commit it. The user re-runs it deliberately.
                for attempt in 0..2 {
                    let sid = match session {
                        Some(s) => s,
                        None => {
                            // On a task of its own: a session that opens after
                            // the run was stopped must still be closed.
                            let (client, opened) = (client.clone(), sink.clone());
                            let open = tokio::spawn(async move {
                                let info = client.open_session(conn).await?;
                                let id = info.id;
                                opened.send(Msg::SessionOpened {
                                    tab: tab_id,
                                    run: run_id,
                                    connection: conn,
                                    session: info,
                                });
                                Ok::<_, sqail_client::Error>(id)
                            });
                            let mut stop = stop.clone();
                            tokio::select! {
                                opened = open => match opened {
                                    Ok(Ok(sid)) => sid,
                                    Ok(Err(e)) => return sink.send(fail(e.to_string())),
                                    Err(e) => return sink.send(fail(e.to_string())),
                                },
                                _ = stop.wait_for(|s| *s != StopSignal::Go) => {
                                    return sink.send(not_run(in_tx));
                                }
                            }
                        }
                    };
                    if stopped() {
                        return sink.send(not_run(in_tx));
                    }
                    if let Some(begin) = begin {
                        let mut breq = QueryRequest::new(begin);
                        breq.max_rows = Some(1);
                        match client.query_all(On::Session(sid), &breq).await {
                            Ok(events) => {
                                if let Some(QueryEvent::Error { message, .. }) = events
                                    .into_iter()
                                    .find(|e| matches!(e, QueryEvent::Error { .. }))
                                {
                                    return sink.send(fail(format!("{begin}: {message}")));
                                }
                            }
                            Err(e) if is_session_gone(&e) => {
                                if attempt > 0 || in_tx {
                                    return sink.send(gone(&e));
                                }
                                session = None;
                                continue;
                            }
                            Err(e) => return sink.send(fail(e.to_string())),
                        }
                        if stopped() {
                            return sink.send(not_run(true));
                        }
                    }
                    match client.query_with_id(On::Session(sid), &req, query_id).await {
                        Ok(stream) => {
                            // Stopped before the service knew the query: the
                            // cancel sent then found nothing.
                            if stopped() {
                                let client = client.clone();
                                tokio::spawn(async move { client.cancel(query_id).await });
                            }
                            return forward_events(stream.events, tab_id, run_id, |m| sink.send(m))
                                .await;
                        }
                        Err(e) if is_session_gone(&e) => {
                            if attempt > 0 || in_tx {
                                return sink.send(gone(&e));
                            }
                            // A manual-commit tab sends BEGIN again on the new one.
                            session = None;
                        }
                        Err(e) => return sink.send(fail(e.to_string())),
                    }
                }
            })
        });
    }

    /// Stop: take no more rows and cancel the query on the service. The run
    /// ends when the service says so, or with [`Self::abandon_run`].
    pub fn cancel_run(&mut self, idx: usize) {
        if let Some(run) = self.tabs.get_mut(idx).and_then(|t| t.run.as_mut())
            && run.stop()
        {
            let query = run.query_id;
            self.cancel_query(query);
        }
    }

    /// Cancel `query` on the service. One it does not know yet is cancelled
    /// by the run's own task (see [`StopSignal`]).
    fn cancel_query(&self, query: Option<Uuid>) {
        if let (Some(client), Some(query)) = (self.service.client.clone(), query) {
            self.worker.detach(async move {
                let _ = client.cancel(query).await;
            });
        }
    }

    /// End a stopping run without waiting for the service any longer. The
    /// query still has the tab's session, so that is closed; the service
    /// drops its connection, which rolls back an open transaction.
    fn abandon_run(&mut self, idx: usize) {
        let Some(tab) = self.tabs.get_mut(idx) else {
            return;
        };
        let Some(run) = tab.run.as_mut().filter(|r| r.can_abandon()) else {
            return;
        };
        run.abandon();
        let (tab_id, run_id) = (tab.id, run.id);
        let elapsed_ms = run.elapsed().as_millis() as u64;
        if let Some((_, session)) = tab.session.take() {
            run.apply(QueryEvent::Message {
                severity: "warning".into(),
                text: "Stopped waiting for the server and closed this tab's session: an open \
                       transaction is rolled back and temp tables are lost."
                    .into(),
            });
            if let Some(client) = self.service.client.clone() {
                self.worker.detach(async move {
                    let _ = client.close_session(session).await;
                });
            }
        }
        self.handle(Msg::Query {
            tab: tab_id,
            run: run_id,
            event: QueryEvent::Done {
                elapsed_ms,
                cancelled: true,
                in_transaction: Some(false),
            },
        });
    }

    fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    // ----------------------------------------------------------- messages --

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Connected {
                url,
                generation,
                token,
                result,
            } => {
                if generation != self.service.generation
                    || self.service.profile.as_ref().map(|p| &p.url) != Some(&url)
                {
                    return; // a newer connect superseded this one
                }
                let Some((token, store)) = token else {
                    self.service.status =
                        ServiceStatus::Failed("no token stored for this service".into());
                    self.dialog = Dialog::Welcome(WelcomeForm::for_url(&url));
                    return;
                };
                self.service.token_store = Some(store);
                match result {
                    Ok((client, info)) => {
                        self.service.client = Some(client);
                        self.service.token = Some(token);
                        self.service.info = Some(info);
                        self.service.status = ServiceStatus::Connected;
                        self.refresh_connections();
                    }
                    Err(e) => {
                        let auth = sqail_client::is_auth_error(&e);
                        self.service.status = ServiceStatus::Failed(e.to_string());
                        if auth || matches!(e, sqail_client::Error::CertificateMismatch) {
                            let mut form = WelcomeForm::for_url(&url);
                            form.error = Some(e.to_string());
                            self.dialog = Dialog::Welcome(form);
                        }
                    }
                }
            }
            Msg::Connections(Ok(list)) => {
                // Tabs bound to a deleted profile lose their binding. The
                // service closed its sessions, rolling back any transaction.
                for tab in &mut self.tabs {
                    if tab
                        .connection
                        .is_some_and(|c| !list.iter().any(|x| x.id == c))
                    {
                        tab.connection = None;
                        tab.session = None;
                        tab.in_transaction = false;
                    }
                }
                // Only when there is no choice to make: with several, binding
                // the first one could run SQL on a database nobody picked.
                if let [only] = list.as_slice()
                    && only.engine.is_known()
                    && self.tabs.iter().all(|t| t.connection.is_none())
                    && let Some(tab) = self.tabs.get_mut(self.active)
                {
                    tab.connection = Some(only.id);
                }
                self.schema.retain(&list);
                self.service.connections = list;
            }
            Msg::Connections(Err(e)) => {
                self.notify(format!("Could not load connections: {e}"), true)
            }
            Msg::ServiceReach { generation, reach } => self.service_reach(generation, reach),
            Msg::TokenSaved { profile, result } => self.token_saved(profile, result),
            Msg::Probed(r) => {
                if let Dialog::Welcome(form) = &mut self.dialog {
                    form.on_probed(r);
                }
            }
            Msg::Provisioned(r) => match r {
                Ok(p) => {
                    let profile = ServiceProfile {
                        name: "Local".into(),
                        url: p.url.clone(),
                        fingerprint: Some(p.fingerprint.clone()),
                        local: true,
                        client_cert: None,
                        client_key: None,
                    };
                    self.adopt_service(profile, &p.token);
                }
                Err(e) => {
                    if let Dialog::Welcome(form) = &mut self.dialog {
                        form.busy = false;
                        form.error = Some(e);
                    }
                }
            },
            Msg::ConnTested { form, result } => {
                // Not for a form that was closed and opened again meanwhile.
                if let Dialog::Connection(f) = &mut self.dialog
                    && f.nonce == form
                {
                    f.on_tested(result);
                }
            }
            Msg::EntraSignedIn {
                form,
                client_id,
                result,
            } => {
                if let Dialog::Connection(f) = &mut self.dialog
                    && f.nonce == form
                {
                    f.on_signed_in(client_id, result);
                }
            }
            Msg::ConnCertPicked {
                form: nonce,
                kind,
                result,
            } => {
                if let Dialog::Connection(form) = &mut self.dialog
                    && form.nonce == nonce
                {
                    match result {
                        None => {}
                        Some(Ok((name, pem))) => form.set_cert(kind, name, pem),
                        Some(Err(e)) => form.error = Some(e),
                    }
                }
            }
            Msg::ConnDatabases(key, r) => {
                if let Dialog::Connection(form) = &mut self.dialog {
                    form.on_databases(key, r);
                }
            }
            Msg::ConnSaved(r) => match r {
                Ok(conn) => {
                    let asked_confirm_writes = matches!(
                        &self.dialog,
                        Dialog::Connection(form) if form.confirm_writes
                    );
                    self.dialog = Dialog::None;
                    // An older service ignores the option.
                    if asked_confirm_writes && !conn.confirm_writes {
                        self.notify(
                            "Saved, but this sqail-service is too old to store “Confirm \
                             writes”. Update the service.",
                            true,
                        );
                    } else {
                        self.notify(format!("Saved connection “{}”.", conn.name), false);
                    }
                    self.schema.invalidate(conn.id);
                    if let Some(tab) = self.tabs.get_mut(self.active)
                        && tab.connection.is_none()
                    {
                        tab.connection = Some(conn.id);
                    }
                    self.refresh_connections();
                }
                Err(e) => {
                    if let Dialog::Connection(form) = &mut self.dialog {
                        form.saving = false;
                        form.error = Some(e);
                    }
                }
            },
            Msg::AzureDiscovered { source, result } => {
                if let Dialog::AzureDiscover(form) = &mut self.dialog
                    && form.source == source
                {
                    form.on_discovered(result, &self.service.connections);
                }
            }
            Msg::AzureAdded { added, errors } => {
                self.refresh_connections();
                match errors.first() {
                    None => {
                        self.dialog = Dialog::None;
                        let s = if added == 1 { "" } else { "s" };
                        self.notify(format!("Added {added} connection{s} from Azure."), false);
                    }
                    Some(first) => {
                        let msg = format!("Added {added}, {} failed: {first}", errors.len());
                        if let Dialog::AzureDiscover(form) = &mut self.dialog {
                            form.saving = false;
                            form.error = Some(msg);
                        } else {
                            self.notify(msg, true);
                        }
                    }
                }
            }
            Msg::TreeSaved(errors) => {
                self.refresh_connections();
                if let Some(first) = errors.first() {
                    self.notify(format!("Could not save: {first}"), true);
                }
            }
            Msg::ConnDeleted(r) => match r {
                Ok(_) => self.refresh_connections(),
                Err(e) => self.notify(format!("Delete failed: {e}"), true),
            },
            Msg::SessionOpened {
                tab,
                run,
                connection,
                session,
            } => {
                let waiting =
                    |t: &&mut Tab| t.run.as_ref().is_some_and(|r| r.id == run && r.running);
                if let Some(t) = self.tab_mut(tab).filter(waiting) {
                    t.session = Some((connection, session.id));
                } else if let Some(client) = self.service.client.clone() {
                    // The run was stopped or its tab closed meanwhile.
                    self.worker.detach(async move {
                        let _ = client.close_session(session.id).await;
                    });
                }
            }
            Msg::Query { tab, run, event } => {
                let done = matches!(event, QueryEvent::Done { .. });
                if let Some(r) = self
                    .tab_mut(tab)
                    .and_then(|t| t.run.as_mut())
                    .filter(|r| r.id == run && r.running)
                {
                    r.apply(event);
                    let in_tx = r.in_transaction;
                    if done {
                        if let Some(t) = self.tab_mut(tab) {
                            t.in_transaction = in_tx == Some(true);
                        }
                        self.record_history(tab);
                        crate::schema::after_run(self, tab);
                    }
                }
            }
            Msg::QueryFailed {
                tab,
                run,
                error,
                session_gone,
            } => {
                // The session stays unless it is really gone: any other failure
                // (e.g. 409 "session busy") leaves it, its settings and its
                // transaction intact. Failures of stale runs change nothing.
                if let Some(t) = self
                    .tab_mut(tab)
                    .filter(|t| t.run.as_ref().is_some_and(|r| r.id == run && r.running))
                {
                    if session_gone {
                        t.session = None;
                        t.in_transaction = false;
                    }
                    if let Some(r) = t.run.as_mut() {
                        r.fail(error);
                    }
                    self.record_history(tab);
                }
            }
            Msg::SessionFree { tab } => {
                if let Some(t) = self.tab_mut(tab) {
                    t.session_busy = false;
                }
            }
            Msg::Schema(m) => {
                self.schema.apply(m);
                for t in &mut self.tabs {
                    if t.completion.is_some() || t.completion_pending.is_some() {
                        t.completion_stale = true;
                    }
                }
            }
            Msg::OpenInTab {
                connection,
                title,
                text,
                run,
            } => {
                let idx = self.open_text_tab(connection, title, text.clone());
                if run {
                    self.run_sql(idx, text);
                }
            }
            Msg::FileOpened(Ok((path, text, format))) => {
                let conn = self.tabs.get(self.active).and_then(|t| t.connection);
                // Reuse an untouched empty tab.
                let idx = match self.tabs.get(self.active) {
                    Some(t) if t.text.is_empty() && t.path.is_none() && t.run.is_none() => {
                        self.active
                    }
                    _ => self.new_tab(conn),
                };
                let tab = &mut self.tabs[idx];
                tab.set_file(path, text);
                tab.format = format;
            }
            Msg::FileOpened(Err(e)) => self.notify(format!("Open failed: {e}"), true),
            Msg::FileSaved { tab, result, close } => match result {
                Ok((path, written)) => {
                    if let Some(t) = self.tab_mut(tab) {
                        t.mark_saved(path, written);
                    }
                    if close && let Some(idx) = self.tabs.iter().position(|t| t.id == tab) {
                        self.close_tab(idx);
                    }
                }
                Err(e) => self.notify(format!("Save failed: {e}"), true),
            },
            Msg::Notice { text, error } => self.notify(text, error),
            Msg::Assistant { run, update } => self.assistant_update(run, update),
            Msg::AssistantKey { name, state } => {
                use crate::settings_ui::KeyState;
                match (&mut self.dialog, state) {
                    (Dialog::Settings(page), state) => page.key_state(name, state),
                    // Saved on closing the window.
                    (_, KeyState::Failed(e)) => {
                        self.notify(format!("Could not save the API key: {e}"), true)
                    }
                    _ => {}
                }
            }
            Msg::ImportPicked {
                conn,
                schema,
                table,
                path,
            } => self.open_import(conn, schema, table, path),
            Msg::EditReady {
                tab,
                run,
                result,
                state,
            } => {
                if let Some(r) = self
                    .tab_mut(tab)
                    .and_then(|t| t.run.as_mut())
                    .filter(|r| r.id == run)
                {
                    match state {
                        Ok(s) => {
                            r.edit = Some((result, *s));
                            r.edit_status = None;
                        }
                        Err(e) => r.edit_status = Some(e),
                    }
                }
            }
            Msg::EditsApplied { tab, result } => match result {
                Ok(n) => {
                    let committed = matches!(
                        &self.dialog,
                        Dialog::ApplyEdits(d) if d.tx == crate::editing::EditTx::Commit
                    );
                    self.dialog = Dialog::None;
                    if committed {
                        self.notify(format!("Applied {n} change(s)."), false);
                    } else {
                        // They are part of the tab's transaction now.
                        if let Some(t) = self.tab_mut(tab) {
                            t.in_transaction = true;
                        }
                        self.notify(
                            format!(
                                "Applied {n} change(s), not committed yet: \
                                 Commit or Rollback in the toolbar."
                            ),
                            false,
                        );
                    }
                    if let Some(idx) = self.tabs.iter().position(|t| t.id == tab) {
                        let sql = self.tabs[idx].run.as_ref().map(|r| r.sql.clone());
                        if let Some(sql) = sql {
                            self.run_sql(idx, sql);
                        }
                    }
                }
                Err(e) => {
                    if let Dialog::ApplyEdits(d) = &mut self.dialog {
                        d.busy = false;
                        d.error = Some(e);
                    }
                }
            },
            Msg::Plan { tab, run, result } => {
                if let Some(r) = self
                    .tab_mut(tab)
                    .and_then(|t| t.run.as_mut())
                    .filter(|r| r.id == run && r.running)
                {
                    match result {
                        Ok(plan) => r.set_plan(plan),
                        Err(e) => r.fail(e),
                    }
                }
            }
            Msg::DesignerLoaded { id, result } => crate::designer::loaded(self, id, result),
            Msg::DesignerApplied { id, result } => crate::designer::applied(self, id, result),
            Msg::TableDropped {
                conn,
                schema,
                table,
                result,
            } => match result {
                Ok(()) => {
                    let kind = match &self.dialog {
                        Dialog::DropTable(d) => d.kind.clone(),
                        _ => crate::dialogs::DropKind::Table,
                    };
                    self.dialog = Dialog::None;
                    self.notify(format!("Dropped {} {table}.", kind.noun()), false);
                    if kind.is_routine() {
                        self.schema.invalidate_schema(conn, &schema);
                    } else {
                        self.schema.invalidate_table(conn, &schema, &table);
                        crate::designer::forget_table(self, conn, &schema, &table);
                    }
                }
                Err(e) => {
                    if let Dialog::DropTable(d) = &mut self.dialog {
                        d.busy = false;
                        d.error = Some(e);
                    }
                }
            },
            Msg::ImportColumns(r) => {
                if let Dialog::Import(f) = &mut self.dialog {
                    f.set_columns(r);
                }
            }
            Msg::ImportProgress(n) => {
                if let Dialog::Import(f) = &mut self.dialog {
                    f.progress = n;
                }
            }
            Msg::ImportDone(r) => {
                if let Ok(n) = &r {
                    self.notify(format!("Imported {n} rows."), false);
                }
                if let Dialog::Import(f) = &mut self.dialog {
                    f.busy = false;
                    f.result = Some(r);
                }
            }
        }
    }

    /// Show the CSV import dialog for `path` into `schema.table`.
    pub fn open_import(&mut self, conn: Uuid, schema: String, table: String, path: PathBuf) {
        let Some(engine) = self.engine_of(Some(conn)) else {
            return;
        };
        match crate::transfer::preview_csv(&path, true, None, None) {
            Ok(preview) => {
                self.dialog = Dialog::Import(Box::new(crate::dialogs::ImportForm::new(
                    conn,
                    engine,
                    schema.clone(),
                    table.clone(),
                    path,
                    preview,
                )));
                if let Some(client) = self.service.client.clone() {
                    self.worker.run(async move {
                        Msg::ImportColumns(
                            client
                                .columns(conn, Some(&schema), &table)
                                .await
                                .map_err(|e| e.to_string()),
                        )
                    });
                }
            }
            Err(e) => self.notify(format!("Cannot read CSV: {e:#}"), true),
        }
    }

    /// Show the query plan of the statement at the cursor (plan viewer).
    pub fn explain(&mut self, idx: usize, analyze: bool) {
        let Some(client) = self.service.client.clone() else {
            return;
        };
        let engine = self.engine_of(self.tabs.get(idx).and_then(|t| t.connection));
        let Some(tab) = self.tabs.get_mut(idx) else {
            return;
        };
        let Some(conn) = tab.connection else {
            self.notify("Choose a connection for this tab first.", true);
            return;
        };
        if tab.run.as_ref().is_some_and(|r| r.running) {
            return;
        }
        let sql = tab.current_sql(engine).trim().to_string();
        if sql.is_empty() {
            return;
        }
        let run_id = self.next_run;
        self.next_run += 1;
        let mut run = Run::new(run_id, sql.clone());
        run.pane = crate::results::Pane::Plan;
        let stop = run.stop_signal();
        tab.run = Some(run);
        let on = match tab.session {
            Some((c, s)) if c == conn => On::Session(s),
            _ => On::Connection(conn),
        };
        let tab_id = tab.id;
        self.worker.spawn(move |sink| {
            unless_abandoned(stop, async move {
                sink.send(Msg::Plan {
                    tab: tab_id,
                    run: run_id,
                    result: client
                        .explain(on, &sql, analyze)
                        .await
                        .map_err(|e| e.to_string()),
                });
            })
        });
    }

    // ----------------------------------------------------------- editing --

    /// Whether the shown result of tab `idx` can be edited; the reason if not.
    pub fn editability(&self, idx: usize) -> Result<(), String> {
        let tab = self.tabs.get(idx).ok_or("no tab")?;
        let conn = tab
            .connection
            .and_then(|c| self.service.connection(c))
            .ok_or("no connection")?;
        if conn.read_only {
            return Err("The connection is read-only".into());
        }
        let run = tab.run.as_ref().ok_or("no results")?;
        if run.results.len() != 1 {
            return Err("Only a query with a single result can be edited".into());
        }
        // Edits run on the session the result came from, never a fresh one.
        tab.session
            .filter(|(c, _)| Some(*c) == tab.connection)
            .ok_or("The tab's session was closed; run the query again to edit")?;
        crate::editing::source_table(&run.sql, conn.engine)
            .map(|_| ())
            .ok_or_else(|| {
                "Editing works for a simple SELECT from one table (no joins or grouping)".into()
            })
    }

    fn start_edit(&mut self, idx: usize) {
        let Some(client) = self.service.client.clone() else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(idx) else {
            return;
        };
        let session = tab
            .session
            .filter(|(c, _)| Some(*c) == tab.connection)
            .map(|(_, s)| s);
        let (Some(conn), Some(session), Some(run)) = (tab.connection, session, tab.run.as_mut())
        else {
            return;
        };
        let Some(engine) = self.service.connection(conn).map(|c| c.engine) else {
            return;
        };
        let Some(source) = crate::editing::source_table(&run.sql, engine) else {
            return;
        };
        run.edit_status = Some("Loading table information…".into());
        let columns = run.results[0].columns.clone();
        let (tab_id, run_id) = (tab.id, run.id);
        self.worker.run(async move {
            // Look the table up where the query ran: the session's search
            // path, database and temporary tables decide which table it is.
            let state = match client
                .session_columns(session, source.schema.as_deref(), &source.table)
                .await
            {
                Ok(cols) if cols.is_empty() => Err(format!("table {} not found", source.table)),
                Ok(cols) => crate::editing::EditState::new(engine, source, &columns, &cols)
                    .map(Box::new)
                    .map_err(|e| e.to_string()),
                Err(e) => Err(e.to_string()),
            };
            Msg::EditReady {
                tab: tab_id,
                run: run_id,
                result: 0,
                state,
            }
        });
    }

    fn review_edits(&mut self, idx: usize) {
        let Some(tab) = self.tabs.get(idx) else {
            return;
        };
        let session = tab
            .session
            .filter(|(c, _)| Some(*c) == tab.connection)
            .map(|(_, s)| s);
        let (Some(session), Some(run)) = (session, tab.run.as_ref()) else {
            self.notify(
                "The tab's session was closed; run the query again to edit.",
                true,
            );
            return;
        };
        if tab.session_busy {
            return self.notify(
                "Wait for the export to finish; it uses this tab's session.",
                true,
            );
        }
        let Some((ri, e)) = run.edit.as_ref() else {
            return;
        };
        let stmts = match e.statements(&run.results[*ri]) {
            Ok(s) => s,
            Err(err) => {
                self.notify(format!("Cannot apply the edits: {err}"), true);
                return;
            }
        };
        let previews = stmts
            .iter()
            .map(|(sql, params)| crate::editing::preview(e.engine, sql, params))
            .collect();
        self.dialog = Dialog::ApplyEdits(Box::new(crate::dialogs::ApplyEdits {
            tab: tab.id,
            session,
            tx: crate::editing::EditTx::for_tab(tab.autocommit, tab.in_transaction),
            engine: e.engine,
            statements: stmts,
            previews,
            busy: false,
            error: None,
        }));
    }

    // ------------------------------------------------------------ export --

    /// Export the shown result (from memory) or re-run the query to a file.
    pub fn export(&mut self, idx: usize, format: crate::transfer::Format, whole: bool) {
        use crate::transfer::{Exporter, export_query};
        let Some(tab) = self.tabs.get(idx) else {
            return;
        };
        let (Some(run), Some(conn)) = (tab.run.as_ref(), tab.connection) else {
            return;
        };
        let Some(engine) = self.engine_of(Some(conn)) else {
            return;
        };
        let stem: String = tab
            .title
            .trim_end_matches(".sql")
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        let file_name = format!("{stem}.{}", format.extension());
        let mut opts = crate::transfer::ExportOptions {
            table: None,
            csv_bom: self.settings.export_csv_bom,
            csv_null: self.settings.export_csv_null.clone(),
        };
        if let crate::results::Pane::Result(i) = run.pane {
            opts.table = crate::transfer::insert_target(
                &run.sql,
                engine,
                i,
                run.results.len(),
                !(run.failed || run.cancelled),
            );
        }
        let pick = move || async move {
            rfd::AsyncFileDialog::new()
                .add_filter(format.label(), &[format.extension()])
                .set_file_name(&file_name)
                .save_file()
                .await
                .map(|f| f.path().to_path_buf())
        };
        if whole {
            // Re-run only the statement behind the shown result, on the tab's
            // session (temp tables, settings, uncommitted rows), and only if
            // it just reads.
            let crate::results::Pane::Result(i) = run.pane else {
                self.notify("Show a result set to export it.", true);
                return;
            };
            if run.running {
                self.notify("Wait for the query to finish, then export.", true);
                return;
            }
            let Some(client) = self.service.client.clone() else {
                return;
            };
            let finished = !(run.failed || run.cancelled);
            let sql = match crate::transfer::statement_for_result(
                &run.sql,
                engine,
                i,
                run.results.len(),
                finished,
            ) {
                Ok(sql) => sql,
                Err(e) => return self.notify(e, true),
            };
            let columns: Vec<String> = run.results[i]
                .columns
                .iter()
                .map(|c| c.name.clone())
                .collect();
            let on = match tab.session.filter(|(c, _)| *c == conn) {
                Some((_, s)) => On::Session(s),
                None => On::Connection(conn),
            };
            // The session runs one query at a time: runs in the tab wait
            // for the export instead of failing with "session busy".
            let busy = matches!(on, On::Session(_));
            if busy && tab.session_busy {
                return self.notify("An export is already running in this tab.", true);
            }
            let tab_id = tab.id;
            self.worker.spawn(move |sink| async move {
                let _free = busy.then(|| FreeSession(sink.clone(), tab_id));
                let Some(path) = pick().await else { return };
                let mut last = 0;
                let progress = |n: u64| {
                    if n >= last + 50_000 {
                        last = n;
                        sink.send(Msg::Notice {
                            text: format!("Exporting… {n} rows"),
                            error: false,
                        });
                    }
                };
                let cols = Some(columns.as_slice());
                let res = export_query(
                    &client, on, engine, &sql, cols, &path, format, &opts, progress,
                )
                .await;
                sink.send(match res {
                    Ok(done) => {
                        let (text, error) =
                            crate::transfer::export_notice(done.rows, &path, done.truncated, true);
                        Msg::Notice { text, error }
                    }
                    Err(e) => Msg::Notice {
                        text: format!("Export failed: {e:#}"),
                        error: true,
                    },
                });
            });
            if busy {
                self.tabs[idx].session_busy = true;
            }
        } else {
            let crate::results::Pane::Result(i) = run.pane else {
                self.notify("Show a result set to export it.", true);
                return;
            };
            let Some(rs) = run.results.get(i) else { return };
            let (columns, cells) = (rs.columns.clone(), rs.cells().to_vec());
            let truncated = rs.truncated;
            self.worker.spawn(move |sink| async move {
                let Some(path) = pick().await else { return };
                let res = tokio::task::spawn_blocking(move || {
                    let width = columns.len().max(1);
                    let mut ex = Exporter::create(&path, format, columns, engine, &opts)?;
                    for r in cells.chunks(width) {
                        ex.row(r)?;
                    }
                    ex.finish().map(|n| (n, path))
                })
                .await;
                sink.send(match res {
                    Ok(Ok((n, path))) => {
                        let (text, error) =
                            crate::transfer::export_notice(n, &path, truncated, false);
                        Msg::Notice { text, error }
                    }
                    Ok(Err(e)) => Msg::Notice {
                        text: format!("Export failed: {e:#}"),
                        error: true,
                    },
                    Err(e) => Msg::Notice {
                        text: format!("Export failed: {e}"),
                        error: true,
                    },
                });
            });
        }
    }

    // -------------------------------------------------------------- files --

    pub fn open_file(&mut self) {
        self.worker.run(async {
            let Some(file) = rfd::AsyncFileDialog::new()
                .add_filter("SQL", &["sql"])
                .add_filter("All files", &["*"])
                .pick_file()
                .await
            else {
                return Msg::Notice {
                    text: String::new(),
                    error: false,
                };
            };
            Self::read_file(file.path().to_path_buf())
        });
    }

    /// Open `path` in a tab (read off the UI thread).
    pub fn open_path(&mut self, path: PathBuf) {
        self.worker.run(async move { Self::read_file(path) });
    }

    fn read_file(path: PathBuf) -> Msg {
        Msg::FileOpened(crate::textfile::read(&path).map(|(t, f)| (path, t, f)))
    }

    pub fn save_tab(&mut self, idx: usize, save_as: bool) {
        self.save_tab_then(idx, save_as, false);
    }

    /// Save, and close the tab once it is saved (not when the save dialog
    /// is cancelled or the write fails).
    pub fn save_and_close_tab(&mut self, idx: usize) {
        self.save_tab_then(idx, false, true);
    }

    fn save_tab_then(&mut self, idx: usize, save_as: bool, close: bool) {
        let tab = &mut self.tabs[idx];
        if !crate::textfile::can_encode(&tab.text, &tab.format) {
            let from = tab.format.encoding.label();
            tab.format.encoding = crate::textfile::Encoding::Utf8;
            tab.format.bom = false;
            let title = tab.title.clone();
            self.notify(
                format!("{title} has characters that {from} cannot hold, so it is saved as UTF-8"),
                false,
            );
        }
        let tab = &self.tabs[idx];
        let (id, text, format) = (tab.id, tab.text.clone(), tab.format);
        let known = tab.path.clone().filter(|_| !save_as);
        // A tab can have any name; a file can't.
        let name = tab
            .title
            .trim_end_matches(".sql")
            .replace(|c: char| c.is_control() || r#"/\:*?"<>|"#.contains(c), "_");
        let suggested = format!("{name}.sql");
        self.worker.run(async move {
            let path = match known {
                Some(p) => p,
                None => match rfd::AsyncFileDialog::new()
                    .add_filter("SQL", &["sql"])
                    .set_file_name(&suggested)
                    .save_file()
                    .await
                {
                    Some(f) => f.path().to_path_buf(),
                    None => {
                        return Msg::Notice {
                            text: String::new(),
                            error: false,
                        };
                    }
                },
            };
            // The tab text as it was before encoding is what counts as saved.
            let result = std::fs::write(&path, crate::textfile::encode(&text, &format))
                .map(|_| (path, text))
                .map_err(|e| e.to_string());
            Msg::FileSaved {
                tab: id,
                result,
                close,
            }
        });
    }

    // ---------------------------------------------------------- shortcuts --

    fn shortcuts(&mut self, ctx: &egui::Context) {
        // Dialogs and palettes own the keyboard while they are open.
        if !matches!(self.dialog, Dialog::None) || self.palette.is_some() {
            return;
        }
        let tab = self.tabs.get(self.active);
        let running = tab.is_some_and(|t| t.run.as_ref().is_some_and(|r| r.running));
        // Where the keyboard focus is (as of the last frame).
        let (focused, text_field) = self.focus_seen;
        let in_editor = focused.is_some() && focused == tab.map(|t| t.editor_id());
        let in_find =
            focused.is_some() && focused == tab.map(|t| crate::editor::find_field_id(t.id));
        // Typing anywhere but the SQL editor (find bar, filters, a grid cell,
        // a designer or viewer window, the assistant): editor commands
        // (Ctrl+W, Ctrl+Enter, Ctrl+S, …) stay off.
        let typing_elsewhere = !in_editor && text_field;
        let completing = in_editor && tab.is_some_and(|t| t.completion.is_some());
        let bindings = self.keymap.bindings().to_vec();
        for (sc, cmd) in bindings {
            let find_cmd = matches!(
                cmd,
                Command::Find | Command::FindNext | Command::FindPrevious
            );
            if typing_elsewhere && !cmd.is_global() && !(in_find && find_cmd) {
                continue;
            }
            // Esc only means "cancel" while something is running, and only
            // when no inner widget wants it (the completion popup; the find
            // bar and a cell editor are covered above).
            if cmd == Command::Cancel && (!running || completing) {
                continue;
            }
            if ctx.input_mut(|i| crate::commands::consume_exact(i, &sc)) {
                self.execute(ctx, cmd);
            }
        }
    }

    /// Run a command from a shortcut, menu or the palette.
    pub fn execute(&mut self, ctx: &egui::Context, cmd: Command) {
        let idx = self.active;
        match cmd {
            Command::RunCurrent => self.editor_action(EditorAction::RunCurrent),
            Command::RunScript => self.editor_action(EditorAction::RunAll),
            Command::Cancel => self.editor_action(EditorAction::Cancel),
            Command::Explain => self.explain(idx, false),
            Command::ExplainAnalyze => self.explain(idx, true),
            Command::Commit => self.editor_action(EditorAction::Commit),
            Command::Rollback => self.editor_action(EditorAction::Rollback),
            Command::ToggleAutocommit => {
                if let Some(t) = self.tabs.get_mut(idx) {
                    t.autocommit = !t.autocommit;
                    let state = if t.autocommit { "on" } else { "off" };
                    self.notify(format!("Auto-commit {state} for this tab."), false);
                }
            }
            Command::NewTab => {
                // On the tree's connection when that was used last.
                let conn = self.schema.connection_in_use(&self.service);
                self.new_tab(conn);
            }
            Command::CloseTab => self.request_close_tab(idx),
            Command::NextTab if !self.tabs.is_empty() => self.active = (idx + 1) % self.tabs.len(),
            Command::PrevTab if !self.tabs.is_empty() => {
                self.active = (idx + self.tabs.len() - 1) % self.tabs.len()
            }
            Command::NextTab | Command::PrevTab => {}
            Command::OpenFile => self.open_file(),
            Command::Save => self.save_tab(idx, false),
            Command::SaveAs => self.save_tab(idx, true),
            Command::Find => {
                if let Some(t) = self.tabs.get_mut(idx) {
                    t.find.open = true;
                    t.find.focus = true;
                }
            }
            Command::FindNext | Command::FindPrevious => {
                if let Some(t) = self.tabs.get_mut(idx) {
                    t.find.open = true;
                    if t.find.query.is_empty() {
                        t.find.focus = true;
                    } else {
                        t.find.step = Some(cmd == Command::FindPrevious);
                    }
                }
            }
            Command::Format => self.format_tab(idx),
            Command::SaveSnippet => {
                self.dialog = Dialog::SaveSnippet {
                    name: String::new(),
                    sql: self.current_sql_for_snippet(),
                }
            }
            Command::CommandPalette => self.palette = Some(crate::palette::Palette::new(false)),
            Command::QuickOpen => {
                self.load_all_tables();
                self.palette = Some(crate::palette::Palette::new(true));
            }
            Command::FontBigger => self.set_font_size(self.settings.editor_font_size + 1.0),
            Command::FontSmaller => self.set_font_size(self.settings.editor_font_size - 1.0),
            Command::ToggleTheme => {
                let pref = if ctx.theme() == egui::Theme::Dark {
                    ThemePref::Light
                } else {
                    ThemePref::Dark
                };
                self.set_theme(ctx, pref);
            }
            Command::OpenSettings => {
                self.dialog = Dialog::Settings(Box::default());
            }
            Command::TogglePinTab => {
                if let Some(t) = self.tabs.get(idx) {
                    self.set_pinned(idx, !t.pinned);
                }
            }
            Command::RenameTab => self.start_tab_rename(idx),
            Command::ShowConnections => self.show_sidebar(crate::sidebar::View::Connections),
            Command::ShowHistory => self.show_sidebar(crate::sidebar::View::History),
            Command::ShowSnippets => self.show_sidebar(crate::sidebar::View::Snippets),
            Command::ToggleSidebar => {
                self.settings.sidebar_open = !self.settings.sidebar_open;
                self.settings.save();
            }
            Command::ToggleAssistant => {
                self.settings.assistant.open = !self.settings.assistant.open;
                self.settings.save();
                if self.settings.assistant.open {
                    ctx.memory_mut(|m| m.request_focus(crate::assistant::panel::input_id()));
                }
            }
            Command::NewTable => match self.tabs.get(self.active).and_then(|t| t.connection) {
                Some(conn) => crate::designer::open(self, conn, None, None),
                None => self.notify("Choose a connection for this tab first.", true),
            },
            Command::NewConnection => {
                self.dialog = Dialog::Connection(Box::new(ConnForm::new_default()))
            }
            Command::RefreshConnections => {
                self.refresh_connections();
                self.schema.clear();
            }
            Command::ConnectService => self.dialog = Dialog::Welcome(WelcomeForm::default()),
        }
    }

    fn show_sidebar(&mut self, view: crate::sidebar::View) {
        self.sidebar = view;
        if !self.settings.sidebar_open {
            self.settings.sidebar_open = true;
            self.settings.save();
        }
    }

    /// Format the selection, or the whole tab.
    fn format_tab(&mut self, idx: usize) {
        let engine = self.engine_of(self.tabs.get(idx).and_then(|t| t.connection));
        let style = crate::sql::format::Style {
            uppercase: self.settings.format_uppercase,
            indent: self.settings.format_indent,
        };
        let Some(tab) = self.tabs.get_mut(idx) else {
            return;
        };
        let (a, b) = (tab.cursor.primary.index.0, tab.cursor.secondary.index.0);
        let (start, end) = if a == b {
            (0, tab.text.len())
        } else {
            (
                crate::editor::char_to_byte(&tab.text, a.min(b)),
                crate::editor::char_to_byte(&tab.text, a.max(b)),
            )
        };
        match crate::sql::format::format(&tab.text[start..end], engine, &style) {
            Ok(formatted) => {
                tab.undo_point();
                tab.text.replace_range(start..end, &formatted);
                tab.select_bytes(start, start + formatted.len());
                tab.undo_point();
            }
            Err(why) => self.notify(format!("Format: {why}"), true),
        }
    }

    /// Ask for the table lists of every schema of the active connection
    /// (for quick-open).
    fn load_all_tables(&mut self) {
        let Some(conn) = self.tabs.get(self.active).and_then(|t| t.connection) else {
            return;
        };
        let client = self.service.client.clone();
        self.schema.ensure(
            &client,
            &self.worker,
            conn,
            crate::schema::SchemaKey::Schemas,
        );
        for s in self.schema.schema_names(conn) {
            self.schema.ensure(
                &client,
                &self.worker,
                conn,
                crate::schema::SchemaKey::Tables(s),
            );
        }
    }

    /// A menu entry for `cmd`, with its current shortcut.
    fn menu_item(&mut self, ui: &mut egui::Ui, cmd: Command) {
        let label = self.keymap.label(ui.ctx(), cmd);
        if ui
            .add(egui::Button::new(cmd.title()).shortcut_text(label))
            .clicked()
        {
            let ctx = ui.ctx().clone();
            self.execute(&ctx, cmd);
            ui.close();
        }
    }

    /// A collapsed side panel: click anywhere on it to expand it again.
    fn rail(&mut self, ui: &mut egui::Ui, cmd: Command, arrow: &str, name: &str) {
        let rect = ui.max_rect();
        let whole = ui
            .interact(rect, ui.scope_id().with("rail"), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!(
                "Expand the {name} ({})",
                self.keymap.label(ui.ctx(), cmd)
            ));
        if whole.hovered() {
            ui.painter().rect_filled(
                rect.expand(2.0),
                0.0,
                ui.visuals().widgets.hovered.weak_bg_fill,
            );
        }
        ui.vertical_centered(|ui| {
            ui.add(egui::Label::new(RichText::new(arrow).strong()).selectable(false))
        });
        if whole.clicked() {
            let ctx = ui.ctx().clone();
            self.execute(&ctx, cmd);
        }
    }

    fn set_font_size(&mut self, size: f32) {
        self.settings.editor_font_size = size.clamp(9.0, 28.0);
        self.settings.save();
    }

    pub fn editor_action(&mut self, action: EditorAction) {
        let idx = self.active;
        let Some(tab) = self.tabs.get(idx) else {
            return;
        };
        match action {
            EditorAction::RunCurrent => {
                let engine = self.engine_of(tab.connection);
                let sql = tab.current_sql(engine);
                self.run_sql(idx, sql);
            }
            EditorAction::RunAll => {
                let sql = tab.text.clone();
                self.run_sql(idx, sql);
            }
            EditorAction::Cancel => self.cancel_run(idx),
            EditorAction::StopNow => self.abandon_run(idx),
            EditorAction::Commit => self.run_sql(idx, "COMMIT".into()),
            EditorAction::Rollback => self.run_sql(idx, "ROLLBACK".into()),
        }
    }

    // ------------------------------------------------------------- layout --

    fn menu_bar(&mut self, ui: &mut egui::Ui) {
        egui::MenuBar::new().ui(ui, |ui| {
            ui.menu_button("File", |ui| {
                for c in [
                    Command::NewTab,
                    Command::OpenFile,
                    Command::Save,
                    Command::SaveAs,
                    Command::CloseTab,
                    Command::TogglePinTab,
                    Command::RenameTab,
                ] {
                    self.menu_item(ui, c);
                }
                ui.separator();
                self.menu_item(ui, Command::OpenSettings);
                ui.separator();
                if ui.button("Quit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
            ui.menu_button("Edit", |ui| {
                for c in [
                    Command::Find,
                    Command::FindNext,
                    Command::FindPrevious,
                    Command::Format,
                    Command::SaveSnippet,
                    Command::CommandPalette,
                    Command::QuickOpen,
                ] {
                    self.menu_item(ui, c);
                }
                ui.separator();
                let mut up = self.settings.format_uppercase;
                if ui.checkbox(&mut up, "Format: uppercase keywords").changed() {
                    self.settings.format_uppercase = up;
                    self.settings.save();
                }
                let mut auto = self.settings.autocomplete;
                if ui.checkbox(&mut auto, "Complete while typing").changed() {
                    self.settings.autocomplete = auto;
                    self.settings.save();
                }
            });
            ui.menu_button("Query", |ui| {
                for c in [
                    Command::RunCurrent,
                    Command::RunScript,
                    Command::Cancel,
                    Command::Explain,
                    Command::ExplainAnalyze,
                ] {
                    self.menu_item(ui, c);
                }
                ui.separator();
                for c in [
                    Command::Commit,
                    Command::Rollback,
                    Command::ToggleAutocommit,
                ] {
                    self.menu_item(ui, c);
                }
                ui.separator();
                ui.menu_button("Row limit", |ui| {
                    for n in [1_000u64, 10_000, 100_000, 1_000_000] {
                        if ui
                            .radio(self.settings.max_rows == n, format!("{n} rows"))
                            .clicked()
                        {
                            self.settings.max_rows = n;
                            self.settings.save();
                        }
                    }
                });
            });
            ui.menu_button("Connections", |ui| {
                self.menu_item(ui, Command::NewConnection);
                self.menu_item(ui, Command::NewTable);
                self.menu_item(ui, Command::RefreshConnections);
            });
            ui.menu_button("Service", |ui| {
                self.menu_item(ui, Command::ConnectService);
                if ui.button("Reconnect").clicked()
                    && let Some(p) = self.service.profile.clone()
                {
                    self.connect(p);
                }
                let mut auto = self.settings.autostart_local;
                if ui
                    .checkbox(&mut auto, "Start the local service automatically")
                    .changed()
                {
                    self.settings.autostart_local = auto;
                    self.settings.save();
                }
                if self.settings.services.len() > 1 {
                    ui.menu_button("Switch to", |ui| {
                        for s in self.settings.services.clone() {
                            if ui.button(format!("{}  ({})", s.name, s.url)).clicked() {
                                self.settings.active_service = Some(s.url.clone());
                                self.settings.save();
                                self.connect(s);
                            }
                        }
                    });
                }
                ui.separator();
                if ui.button("Forget this service").clicked() {
                    self.forget_service();
                }
            });
            ui.menu_button("View", |ui| {
                ui.menu_button("Theme", |ui| {
                    for pref in ThemePref::ALL {
                        if ui
                            .radio(self.settings.theme == pref, pref.label())
                            .clicked()
                        {
                            self.set_theme(ui.ctx(), pref);
                        }
                    }
                });
                ui.separator();
                for c in [
                    Command::ShowConnections,
                    Command::ShowHistory,
                    Command::ShowSnippets,
                    Command::ToggleSidebar,
                    Command::ToggleAssistant,
                    Command::FontBigger,
                    Command::FontSmaller,
                ] {
                    self.menu_item(ui, c);
                }
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let dark = ui.visuals().dark_mode;
        ui.horizontal(|ui| {
            let (dot, text) = match &self.service.status {
                ServiceStatus::Connected => {
                    let p = self.service.profile.as_ref();
                    let scope = self
                        .service
                        .info
                        .as_ref()
                        .map(|i| i.scope.as_str())
                        .unwrap_or("");
                    (
                        Color32::from_rgb(0x3c, 0xb3, 0x71),
                        format!("{}  · {scope}", p.map(|p| p.url.as_str()).unwrap_or("")),
                    )
                }
                ServiceStatus::Connecting => (
                    Color32::from_rgb(0xe6, 0xa2, 0x3c),
                    "Connecting…".to_string(),
                ),
                ServiceStatus::Unconfigured => (Color32::GRAY, "No service configured".to_string()),
                ServiceStatus::Failed(e) => {
                    (Color32::from_rgb(0xd6, 0x45, 0x45), format!("Service: {e}"))
                }
            };
            ui.label(RichText::new("●").color(dot));
            let resp = ui.label(RichText::new(text).small());
            if let Some(store) = self.service.token_store {
                resp.on_hover_text(format!("Token stored in the {}", store.describe()));
            }
            if matches!(self.service.status, ServiceStatus::Failed(_))
                && let Some(p) = self.service.profile.clone()
                && ui.small_button("Reconnect").clicked()
            {
                self.connect(p);
            }

            if let Some(tab) = self.tabs.get(self.active)
                && let Some(conn) = tab.connection.and_then(|c| self.service.connection(c))
            {
                ui.separator();
                let color = conn
                    .color
                    .as_deref()
                    .and_then(theme::parse_hex)
                    .unwrap_or(theme::accent(dark));
                ui.label(RichText::new("●").color(color));
                let mut label = format!("{} · {}", conn.name, theme::engine_label(conn.engine));
                if let Some(env) = &conn.environment {
                    label.push_str(&format!(" · {env}"));
                }
                if conn.read_only {
                    label.push_str(" · read-only");
                }
                if conn.confirm_writes {
                    label.push_str(" · confirm writes");
                }
                ui.label(RichText::new(label).small());
            }

            if let Some((text, error, at)) = &self.notice
                && !text.is_empty()
                && at.elapsed() < Duration::from_secs(8)
            {
                ui.separator();
                let color = if *error {
                    Color32::from_rgb(0xd6, 0x45, 0x45)
                } else {
                    ui.visuals().weak_text_color()
                };
                ui.label(RichText::new(text).small().color(color));
            }

            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(concat!("sqail ", env!("CARGO_PKG_VERSION")))
                        .small()
                        .weak(),
                );
                if let Some(tab) = self.tabs.get(self.active) {
                    ui.separator();
                    let (line, col) = tab.line_col();
                    ui.label(
                        RichText::new(format!("Ln {line}, Col {col}"))
                            .small()
                            .weak(),
                    );
                }
            });
        });
    }

    fn tab_strip(&mut self, ui: &mut egui::Ui) {
        // Bring the active tab into view when another one becomes active.
        let active = self.tabs.get(self.active).map(|t| t.id);
        let mut state = TabStrip {
            events: Vec::new(),
            rename: self
                .tab_rename
                .take()
                .filter(|r| self.tab_index(r.tab).is_some()),
            reveal: self.revealed_tab != active,
        };
        let pinned = self.tabs.iter().filter(|t| t.pinned).count();
        let strip = ui
            .scope(|ui| {
                if self.settings.pinned_tabs_row && pinned > 0 {
                    // A bar of its own: tinted background, a line below it.
                    egui::Frame::new()
                        .fill(ui.visuals().faint_bg_color)
                        .inner_margin(egui::Margin::symmetric(4, 3))
                        .corner_radius(4)
                        .show(ui, |ui| {
                            self.tab_rows(ui, "pinned_strip", 0..pinned, false, &mut state);
                        });
                    ui.separator();
                    self.tab_rows(ui, "tab_strip", pinned..self.tabs.len(), true, &mut state);
                } else {
                    self.tab_rows(ui, "tab_strip", 0..self.tabs.len(), true, &mut state);
                }
            })
            .response;
        // A table (or other object) dragged from the sidebar opens in a tab
        // of its own.
        if strip.dnd_hover_payload::<SqlDrop>().is_some() {
            let accent = theme::accent(ui.visuals().dark_mode);
            ui.painter().rect(
                strip.rect,
                4.0,
                accent.gamma_multiply(0.15),
                egui::Stroke::new(1.5, accent),
                egui::StrokeKind::Inside,
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
        }
        if let Some(d) = strip.dnd_release_payload::<SqlDrop>() {
            state.events.push(TabEvent::Drop(d));
        }
        self.tab_rename = state.rename;
        // Not from a layout that is about to be redone: rows still move.
        if !ui.ctx().will_discard() {
            self.revealed_tab = active;
        }
        for e in state.events {
            match e {
                TabEvent::Select(i) => self.active = i,
                TabEvent::Close(i) => self.request_close_tab(i),
                TabEvent::Pin(i, pinned) => {
                    self.set_pinned(i, pinned);
                    if pinned && !self.settings.pinned_tabs_row {
                        self.notify(
                            "Pinned. Right-click a tab → “Pinned tabs on a separate row” to \
                             give pinned tabs their own row.",
                            false,
                        );
                    }
                }
                TabEvent::StartRename(i) => self.start_tab_rename(i),
                TabEvent::Renamed(id, name) => {
                    // Not when another tab's rename has started meanwhile.
                    if self.tab_rename.as_ref().is_some_and(|r| r.tab == id) {
                        self.tab_rename = None;
                    }
                    if let Some(name) = name
                        && let Some(tab) = self.tab_mut(id)
                    {
                        tab.rename(&name);
                    }
                }
                TabEvent::New => {
                    self.new_tab(None);
                }
                TabEvent::ToggleRow => {
                    self.settings.pinned_tabs_row = !self.settings.pinned_tabs_row;
                    self.settings.save();
                }
                TabEvent::Drop(d) => self.open_dropped(&d),
            }
        }
    }

    /// Open the statement for a dropped schema object in a new tab, without
    /// running it: what dropping it on a blank editor line inserts.
    fn open_dropped(&mut self, d: &SqlDrop) {
        use crate::sql::complete::Catalog;
        use crate::sql::drop::{ObjectKind, Spot, text_for};
        let item = &d.item;
        let columns = matches!(item.kind, ObjectKind::Table | ObjectKind::View)
            .then(|| crate::schema::TreeCatalog::new(&self.schema, d.connection))
            .and_then(|c| c.columns(&item.schema, &item.name))
            .map(|cols| cols.into_iter().map(|c| c.name).collect::<Vec<_>>());
        let style = crate::sql::format::Style {
            uppercase: self.settings.format_uppercase,
            indent: self.settings.format_indent,
        };
        let text = text_for(item, Spot::Line, columns.as_deref(), &style);
        self.open_text_tab(d.connection, item.name.clone(), text);
    }

    /// The tabs in `range` of `self.tabs`, on as many rows as they need. Only
    /// when the rows would take too much of the window do they scroll.
    fn tab_rows(
        &self,
        ui: &mut egui::Ui,
        id: &str,
        range: std::ops::Range<usize>,
        new_button: bool,
        strip: &mut TabStrip,
    ) {
        #[derive(Clone, Copy)]
        enum Item {
            Pinned,
            Tab(usize),
            New,
        }
        let mut items: Vec<Item> = range.map(Item::Tab).collect();
        if new_button {
            items.push(Item::New);
        } else {
            items.insert(0, Item::Pinned);
        }
        let key = |item: &Item| match item {
            Item::Pinned => (0, 0),
            Item::Tab(i) => (1, self.tabs[*i].id),
            Item::New => (2, 0),
        };
        // Which tabs fit on a row depends on their widths, known once drawn:
        // use the last ones, and lay out again if that put a tab on the
        // wrong row.
        let memory = egui::Id::unique((id, "tab_widths"));
        let known: HashMap<(u8, u64), f32> = ui.data(|d| d.get_temp(memory)).unwrap_or_default();
        let max_height = (ui.available_height() * 0.3).max(64.0);
        egui::ScrollArea::vertical()
            .id_salt(id)
            .max_height(max_height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let avail = ui.available_width();
                let gap = ui.spacing().item_spacing.x;
                let guess: Vec<f32> = items
                    .iter()
                    .map(|i| known.get(&key(i)).copied().unwrap_or(100.0))
                    .collect();
                let rows = wrap_rows(&guess, avail, gap);
                let mut widths = Vec::with_capacity(items.len());
                for row in &rows {
                    ui.horizontal(|ui| {
                        for item in &items[row.clone()] {
                            let rect = match *item {
                                Item::Pinned => {
                                    ui.label(RichText::new("Pinned").small().weak()).rect
                                }
                                Item::Tab(i) => self.tab_button(ui, i, avail, strip),
                                Item::New => {
                                    let resp = ui.button("+").on_hover_text("New tab (Ctrl+T)");
                                    if resp.clicked() {
                                        strip.events.push(TabEvent::New);
                                    }
                                    resp.rect
                                }
                            };
                            widths.push(rect.width());
                        }
                    });
                }
                if wrap_rows(&widths, avail, gap) != rows {
                    ui.ctx().request_discard("tab widths changed");
                }
                let widths: HashMap<_, _> = items.iter().map(key).zip(widths).collect();
                ui.data_mut(|d| d.insert_temp(memory, widths));
            });
    }

    /// Draw tab `i`, at most `max_width` wide; returns where it is.
    fn tab_button(
        &self,
        ui: &mut egui::Ui,
        i: usize,
        max_width: f32,
        strip: &mut TabStrip,
    ) -> egui::Rect {
        let dark = ui.visuals().dark_mode;
        let tab = &self.tabs[i];
        let conn = tab.connection.and_then(|c| self.service.connection(c));
        let color = conn
            .and_then(|c| c.color.as_deref())
            .and_then(theme::parse_hex);
        let selected = i == self.active;
        let accent = theme::accent(dark);
        let frame = egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(8, 3))
            .corner_radius(6)
            .fill(if selected {
                ui.visuals().extreme_bg_color
            } else if tab.pinned {
                accent.gamma_multiply(0.15)
            } else {
                Color32::TRANSPARENT
            })
            .stroke(if selected {
                egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color)
            } else {
                egui::Stroke::NONE
            });
        // The tab's click sense goes in before its contents, so the × button
        // on top of it gets its own clicks.
        let sense = egui::UiBuilder::new().sense(egui::Sense::click());
        let resp = ui
            .scope_builder(sense, |ui| {
                frame.show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        // Not selectable: a click on the text selects the tab.
                        let dot = RichText::new("●").color(color.unwrap_or(
                            if tab.connection.is_some() {
                                theme::accent(dark)
                            } else {
                                Color32::GRAY
                            },
                        ));
                        ui.add(egui::Label::new(dot).selectable(false));
                        if tab.pinned {
                            ui.add(
                                egui::Label::new(RichText::new(PIN).color(accent))
                                    .selectable(false),
                            )
                            .on_hover_text("Pinned: right-click to unpin");
                        }
                        if let Some(r) = strip.rename.as_mut().filter(|r| r.tab == tab.id) {
                            if let Some(name) = tab_rename_field(ui, r, max_width) {
                                strip.events.push(TabEvent::Renamed(tab.id, name));
                            }
                        } else {
                            let mut title = tab.title.clone();
                            if tab.is_dirty() {
                                title.push_str(" •");
                            }
                            let t = RichText::new(title);
                            ui.scope(|ui| {
                                // Room for the dot, pin, spinner and ×.
                                ui.set_max_width((max_width - 100.0).max(60.0));
                                ui.add(
                                    egui::Label::new(if selected { t.strong() } else { t })
                                        .selectable(false)
                                        .truncate(),
                                );
                            });
                        }
                        if tab.run.as_ref().is_some_and(|r| r.running) {
                            ui.spinner();
                        }
                        if !tab.pinned
                            && ui
                                .small_button("×")
                                .on_hover_text("Close (Ctrl+W)")
                                .clicked()
                        {
                            strip.events.push(TabEvent::Close(i));
                        }
                    });
                })
            })
            .response;
        if resp.clicked() {
            strip.events.push(TabEvent::Select(i));
        }
        if resp.double_clicked() {
            strip.events.push(TabEvent::StartRename(i));
        }
        if selected && strip.reveal {
            ui.scroll_to_rect(resp.rect, None);
        }
        // Middle click closes, except pinned tabs.
        if resp.middle_clicked() && !tab.pinned {
            strip.events.push(TabEvent::Close(i));
        }
        resp.context_menu(|ui| {
            if ui.button("Rename tab").clicked() {
                strip.events.push(TabEvent::StartRename(i));
                ui.close();
            }
            let label = if tab.pinned { "Unpin tab" } else { "Pin tab" };
            if ui.button(label).clicked() {
                strip.events.push(TabEvent::Pin(i, !tab.pinned));
                ui.close();
            }
            let mut row = self.settings.pinned_tabs_row;
            if ui
                .checkbox(&mut row, "Pinned tabs on a separate row")
                .clicked()
            {
                strip.events.push(TabEvent::ToggleRow);
                ui.close();
            }
            ui.separator();
            if ui.button("Close tab").clicked() {
                strip.events.push(TabEvent::Close(i));
                ui.close();
            }
        });
        resp.rect
    }

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        let idx = self.active;
        let connections = self.service.connections.clone();
        let Some(tab) = self.tabs.get_mut(idx) else {
            return;
        };
        let mut action = None;
        let mut switch = None;
        // Wraps rather than widening the central panel when the window is narrow.
        ui.horizontal_wrapped(|ui| {
            // Whole widgets move to the next line; their text never wraps.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let current = tab
                .connection
                .and_then(|c| connections.iter().find(|x| x.id == c));
            let label = current.map_or("Choose connection…".to_string(), |c| c.name.clone());
            let before = tab.connection;
            let picker = egui::ComboBox::from_id_salt(("conn_pick", tab.id))
                .selected_text(label)
                .width(220.0)
                .show_ui(ui, |ui| {
                    // Engines newer than this build can't be queried from here.
                    for c in connections.iter().filter(|c| c.engine.is_known()) {
                        let color = c
                            .color
                            .as_deref()
                            .and_then(theme::parse_hex)
                            .unwrap_or(ui.visuals().weak_text_color());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("●").color(color));
                            ui.selectable_value(
                                &mut tab.connection,
                                Some(c.id),
                                format!("{}  ·  {}", c.name, theme::engine_label(c.engine)),
                            );
                        });
                    }
                });
            theme::name_widget(&picker.response, "Connection");
            if tab.connection != before {
                switch = Some(tab.connection);
                tab.connection = before; // set_connection decides
            }
            let running = tab.run.as_ref().is_some_and(|r| r.running);
            // Enabled one by one (not in a child `Ui`) so they wrap with the row.
            let can_run = !running && tab.connection.is_some();
            if ui
                .add_enabled(can_run, egui::Button::new("▶ Run"))
                .on_hover_text("Run the selection, or the statement at the cursor (F5)")
                .clicked()
            {
                action = Some(EditorAction::RunCurrent);
            }
            if ui
                .add_enabled(can_run, egui::Button::new("▶▶ Script"))
                .on_hover_text("Run the whole script (Ctrl+Enter)")
                .clicked()
            {
                action = Some(EditorAction::RunAll);
            }
            if let Some(run) = tab.run.as_ref().filter(|r| r.running) {
                match crate::grid::stop_button(ui, run) {
                    Some(StopClick::Stop) => action = Some(EditorAction::Cancel),
                    Some(StopClick::Now) => action = Some(EditorAction::StopNow),
                    None => {}
                }
            }
            ui.add_space(8.0);
            ui.checkbox(&mut tab.autocommit, "Auto-commit")
                .on_hover_text("Off: the first run opens a transaction that stays open until you commit or roll back");
            if tab.in_transaction {
                ui.add_space(8.0);
                ui.label(
                    RichText::new("Transaction open")
                        .color(Color32::from_rgb(0xe6, 0xa2, 0x3c))
                        .strong(),
                );
                if ui.button("Commit").clicked() {
                    action = Some(EditorAction::Commit);
                }
                if ui.button("Rollback").clicked() {
                    action = Some(EditorAction::Rollback);
                }
            }
        });
        if let Some(conn) = switch {
            self.set_connection(idx, conn);
        }
        if let Some(a) = action {
            self.editor_action(a);
        }
    }

    /// The toolbar background on a connection with *Confirm writes*: its
    /// colour (red when it has none), faint enough to read the text on.
    pub fn toolbar_tint(&self, dark: bool) -> Option<Color32> {
        let conn = self
            .tabs
            .get(self.active)
            .and_then(|t| t.connection)
            .and_then(|c| self.service.connection(c))
            .filter(|c| c.confirm_writes)?;
        let color = conn.color.as_deref().and_then(theme::parse_hex);
        Some(
            color
                .unwrap_or(Color32::from_rgb(0xd6, 0x45, 0x45))
                .gamma_multiply(if dark { 0.35 } else { 0.25 }),
        )
    }

    fn central(&mut self, ui: &mut egui::Ui) {
        self.tab_strip(ui);
        let dark = ui.visuals().dark_mode;
        let idx = self.active;
        match self.toolbar_tint(dark) {
            Some(tint) => {
                egui::Frame::new()
                    .fill(tint)
                    .inner_margin(egui::Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        self.toolbar(ui);
                    });
            }
            None => self.toolbar(ui),
        }
        let engine = self.engine_of(self.tabs.get(idx).and_then(|t| t.connection));
        let conn_color = self
            .tabs
            .get(idx)
            .and_then(|t| t.connection)
            .and_then(|c| self.service.connection(c))
            .and_then(|c| c.color.as_deref())
            .and_then(theme::parse_hex);
        let font_size = self.settings.editor_font_size;

        let has_run = self.tabs.get(idx).is_some_and(|t| t.run.is_some());
        let mut grid_out = crate::grid::GridOutput::default();
        let editable = self.editability(idx);
        let multiline = self.settings.multiline_rows;
        if has_run {
            egui::Panel::bottom(egui::Id::unique(("results", self.tabs[idx].id)))
                .resizable(true)
                .default_size(ui.available_height() * 0.45)
                .size_range(80.0..=ui.available_height() - 80.0)
                .show(ui, |ui| {
                    if let Some(run) = self.tabs[idx].run.as_mut() {
                        grid_out = crate::grid::results_ui(ui, run, editable.clone(), multiline);
                    }
                });
        }
        if grid_out.cancel {
            self.cancel_run(idx);
        }
        if grid_out.stop_now {
            self.abandon_run(idx);
        }
        if grid_out.ask_assistant {
            self.assistant_ask_about_error(idx);
        }
        if let Some(v) = grid_out.view {
            self.viewer = Some(v);
        }
        if let Some((format, whole)) = grid_out.export {
            self.export(idx, format, whole);
        }
        if grid_out.start_edit {
            self.start_edit(idx);
        }
        if grid_out.review_edits {
            self.review_edits(idx);
        }
        if let Some(note) = grid_out.copy_note {
            self.notify(note, false);
        }
        if grid_out.toggle_multiline {
            self.settings.multiline_rows = !self.settings.multiline_rows;
            self.settings.save();
        }
        let mut zoom = 0.0;
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE)
            .show(ui, |ui| {
                zoom = crate::editor::wheel_zoom(ui);
                if let Some(color) = conn_color {
                    let r = ui.available_rect_before_wrap();
                    ui.painter().rect_filled(
                        egui::Rect::from_min_size(r.min, egui::vec2(r.width(), 3.0)),
                        0.0,
                        color,
                    );
                    ui.add_space(3.0);
                }
                let conn = self.tabs.get(idx).and_then(|t| t.connection);
                let catalog = conn.map(|c| crate::schema::TreeCatalog::new(&self.schema, c));
                let style = crate::sql::format::Style {
                    uppercase: self.settings.format_uppercase,
                    indent: self.settings.format_indent,
                };
                if let Some(tab) = self.tabs.get_mut(idx) {
                    let env = crate::editor::EditorEnv {
                        engine,
                        dark,
                        font_size,
                        catalog: catalog
                            .as_ref()
                            .map(|c| c as &dyn crate::sql::complete::Catalog),
                        autocomplete: self.settings.autocomplete,
                        format: &style,
                    };
                    crate::editor::editor_ui(ui, tab, &env);
                }
                // Load whatever the completer looked for and did not find.
                if let (Some(conn), Some(cat)) = (conn, catalog) {
                    let missing = cat.missing.take();
                    for key in missing {
                        self.schema
                            .ensure(&self.service.client, &self.worker, conn, key);
                    }
                }
            });
        if zoom != 0.0 {
            self.set_font_size(self.settings.editor_font_size + zoom);
        }
    }

    fn value_viewer(&mut self, ctx: &egui::Context) {
        let Some((title, text)) = &mut self.viewer else {
            return;
        };
        let mut open = true;
        let pretty = serde_json::from_str::<serde_json::Value>(text)
            .ok()
            .filter(|v| v.is_object() || v.is_array())
            .and_then(|v| serde_json::to_string_pretty(&v).ok());
        egui::Window::new(format!("Value · {title}"))
            .open(&mut open)
            .default_size([520.0, 360.0])
            .resizable(true)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        ui.ctx().copy_text(text.clone());
                    }
                    ui.label(RichText::new(format!("{} characters", text.chars().count())).weak());
                });
                egui::ScrollArea::both().show(ui, |ui| {
                    let mut shown = pretty.clone().unwrap_or_else(|| text.clone());
                    ui.add(
                        egui::TextEdit::multiline(&mut shown)
                            .code_editor()
                            .desired_width(f32::INFINITY)
                            .interactive(true),
                    );
                });
            });
        if !open {
            self.viewer = None;
        }
    }
}

/// Do `work` for a run until the run is abandoned or dropped with its tab.
async fn unless_abandoned(
    mut stop: tokio::sync::watch::Receiver<StopSignal>,
    work: impl Future<Output = ()>,
) {
    tokio::select! {
        () = work => {}
        // An error: the run is gone.
        _ = stop.wait_for(|s| *s == StopSignal::Abandon) => {}
    }
}

/// The run's event stream closed without `Done` (the service stopped, or its
/// query task died): nothing more will arrive for it.
pub const STREAM_ENDED: &str = "The query stream ended unexpectedly (the service may have \
     stopped). The result is incomplete; whether the statement finished is unknown.";

/// Pass a run's events on as messages. A stream that ends without `Done`
/// fails the run, so the tab never waits forever.
async fn forward_events(
    mut events: impl futures::Stream<Item = sqail_client::Result<QueryEvent>> + Unpin,
    tab: u64,
    run: u64,
    mut send: impl FnMut(Msg),
) {
    let fail = |error: String| Msg::QueryFailed {
        tab,
        run,
        error,
        session_gone: false,
    };
    let mut done = false;
    while let Some(ev) = events.next().await {
        match ev {
            Ok(event) => {
                done |= matches!(event, QueryEvent::Done { .. });
                send(Msg::Query { tab, run, event });
            }
            Err(e) => return send(fail(e.to_string())),
        }
    }
    if !done {
        send(fail(STREAM_ENDED.into()));
    }
}

/// A client observer that tells the UI when what requests show about the
/// service changes (not on every request).
fn reach_reporter(
    sink: crate::worker::Sink,
    generation: u64,
) -> impl Fn(sqail_client::Reach) + Send + Sync + 'static {
    use sqail_client::Reach;
    use std::sync::atomic::{AtomicU8, Ordering};
    // The connect that creates the client is its first answer.
    let last = AtomicU8::new(0);
    move |reach| {
        let kind = match reach {
            Reach::Answered => 0,
            Reach::Unreachable(_) => 1,
            Reach::Unauthorized(_) => 2,
        };
        if last.swap(kind, Ordering::Relaxed) != kind {
            sink.send(Msg::ServiceReach { generation, reach });
        }
    }
}

/// Shown instead of running a statement when the tab's transaction is gone.
const TRANSACTION_LOST: &str = "The session was lost, so its open transaction was rolled back. \
     The statement was not run; run it again to start a new transaction.";

/// The tab's session no longer exists on the service (expired, the service
/// restarted, or its database connection dropped).
fn is_session_gone(e: &sqail_client::Error) -> bool {
    match e {
        sqail_client::Error::Api { status: 404, .. } => true,
        sqail_client::Error::Api {
            status: 409,
            problem,
        } => problem
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("lost")),
        _ => false,
    }
}

impl eframe::App for SqailApp {
    fn on_exit(&mut self) {
        self.autosave_workspace(true);
        // Don't leave sessions (and their transactions and locks) behind
        // until the service's idle timeout; don't hang the quit either.
        self.close_sessions(Duration::from_secs(2));
        // Stop the assistant's CLI and remove its transcript.
        self.assistant.close();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Ask before quitting with open transactions (they would roll back).
        if ctx.input(|i| i.viewport().close_requested())
            && !self.allow_close
            && self.tabs.iter().any(|t| t.in_transaction)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Dialog::ConfirmCloseTransaction(None);
        }
        let msgs: Vec<Msg> = self.worker.drain().collect();
        for m in msgs {
            self.handle(m);
        }
        self.shortcuts(&ctx);
        self.follow_omarchy(&ctx);

        egui::Panel::top("menu").show(ui, |ui| self.menu_bar(ui));
        egui::Panel::bottom("status").show(ui, |ui| self.status_bar(ui));
        // Both side panels collapse to a thin rail: click it, drag it open, or
        // use the command; dragging an open panel narrower collapses it.
        let rail_frame =
            egui::Frame::side_top_panel(ui.style()).inner_margin(egui::Margin::symmetric(2, 6));
        // In a narrow window the side panels give way so the editor keeps room.
        let width = ui.available_width();
        let was_open = self.settings.sidebar_open;
        let mut open = was_open;
        egui::Panel::show_switched(
            ui,
            &mut open,
            egui::Panel::left("sidebar-rail")
                .resizable(true)
                .exact_size(RAIL_WIDTH)
                .frame(rail_frame),
            egui::Panel::left("sidebar")
                .resizable(true)
                .default_size(280.0)
                .size_range(180.0..=(width * 0.3).clamp(180.0, 520.0)),
            |ui, expanded| {
                if expanded {
                    crate::sidebar::ui(ui, self);
                } else {
                    self.rail(ui, Command::ToggleSidebar, "»", "object browser");
                }
            },
        );
        // Only a drag on the edge changes `open`; buttons inside the panel
        // change the setting directly.
        if open != was_open {
            self.settings.sidebar_open = open;
            self.settings.save();
        }
        // Whatever the sidebar left, minus room for the editor.
        let assistant_max = (ui.available_width() - 360.0).clamp(300.0, 900.0);
        let was_open = self.settings.assistant.open;
        let mut open = was_open;
        egui::Panel::show_switched(
            ui,
            &mut open,
            egui::Panel::right("assistant-rail")
                .resizable(true)
                .exact_size(RAIL_WIDTH)
                .frame(rail_frame),
            egui::Panel::right("assistant")
                .resizable(true)
                .default_size(420.0)
                .size_range(300.0..=assistant_max),
            |ui, expanded| {
                if expanded {
                    crate::assistant::panel::ui(ui, self);
                } else {
                    self.rail(ui, Command::ToggleAssistant, "«", "AI assistant");
                }
            },
        );
        if open != was_open {
            self.settings.assistant.open = open;
            self.settings.save();
        }
        egui::CentralPanel::default().show(ui, |ui| self.central(ui));

        self.value_viewer(&ctx);
        crate::designer::show(&ctx, self);
        crate::palette::show(&ctx, self);
        self.autosave_workspace(false);
        crate::dialogs::show(&ctx, self);
        self.focus_seen = (ctx.memory(|m| m.focused()), ctx.text_edit_focused());
        let tab = self.tabs.get(self.active);
        let editing =
            self.focus_seen.0.is_some() && self.focus_seen.0 == tab.map(|t| t.editor_id());
        self.schema.tab_seen(tab.map(|t| t.id), editing);

        let running = self
            .tabs
            .iter()
            .any(|t| t.run.as_ref().is_some_and(|r| r.running));
        if running || matches!(self.service.status, ServiceStatus::Connecting) {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() < Duration::from_secs(8))
        {
            ctx.request_repaint_after(Duration::from_secs(1));
        }
    }
}

/// Tells the UI that a background task no longer uses the tab's session,
/// however that task ends.
struct FreeSession(crate::worker::Sink, u64);

impl Drop for FreeSession {
    fn drop(&mut self) {
        self.0.send(Msg::SessionFree { tab: self.1 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_wrap_onto_rows() {
        assert!(wrap_rows(&[], 100.0, 5.0).is_empty());
        assert_eq!(wrap_rows(&[40.0, 40.0], 100.0, 5.0).len(), 1);
        assert_eq!(wrap_rows(&[40.0, 40.0, 40.0], 100.0, 5.0), [0..2, 2..3]);
        // Exactly full, and an item wider than the row.
        assert_eq!(wrap_rows(&[50.0, 45.0, 10.0], 100.0, 5.0), [0..2, 2..3]);
        assert_eq!(
            wrap_rows(&[10.0, 300.0, 10.0], 100.0, 5.0),
            [0..1, 1..2, 2..3]
        );
    }

    fn collect(events: Vec<sqail_client::Result<QueryEvent>>) -> Vec<Msg> {
        let mut out = Vec::new();
        futures::executor::block_on(forward_events(futures::stream::iter(events), 1, 2, |m| {
            out.push(m)
        }));
        out
    }

    fn started() -> sqail_client::Result<QueryEvent> {
        Ok(QueryEvent::Started {
            query_id: Uuid::nil(),
        })
    }

    #[test]
    fn a_stream_without_done_fails_the_run() {
        let msgs = collect(vec![started()]);
        assert_eq!(msgs.len(), 2);
        assert!(matches!(
            &msgs[1],
            Msg::QueryFailed { tab: 1, run: 2, error, session_gone: false } if error == STREAM_ENDED
        ));
        // An empty body too.
        assert!(matches!(&collect(vec![])[..], [Msg::QueryFailed { .. }]));
    }

    #[test]
    fn a_finished_stream_does_not_fail() {
        let done = Ok(QueryEvent::Done {
            elapsed_ms: 1,
            cancelled: false,
            in_transaction: None,
        });
        let msgs = collect(vec![started(), done]);
        assert_eq!(msgs.len(), 2);
        assert!(msgs.iter().all(|m| matches!(m, Msg::Query { .. })));
    }

    #[test]
    fn a_broken_stream_fails_once() {
        let broken = Err(sqail_client::Error::Transport("reset".into()));
        let msgs = collect(vec![started(), broken, started()]);
        assert_eq!(msgs.len(), 2);
        assert!(matches!(&msgs[1], Msg::QueryFailed { error, .. } if error.contains("reset")));
    }
}
