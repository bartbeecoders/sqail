//! The sidebar: connection profiles and a lazily-loaded schema tree.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use egui::{CollapsingHeader, Color32, RichText};
use sqail_client::Client;
use sqail_client::proto::{
    ColumnInfo, Connection, ForeignKeyInfo, IndexInfo, NamedItem, RoutineInfo, SchemaObject,
    SchemaObjectKind, TableInfo, TableKind,
};
use uuid::Uuid;

use crate::app::{Msg, ServiceStatus, SqailApp};
use crate::dialogs::{ConnForm, Dialog, DiscoverForm, DropKind};
use crate::editor::SqlDrop;
use crate::folders::{ConnDrag, Rename, RenameTarget};
use crate::sql;
use crate::sql::drop::{DropItem, ObjectKind};
use crate::theme;

pub enum Load<T> {
    Loading,
    Ready(T),
    Failed(String),
}

/// What a schema request fetched.
pub enum SchemaData {
    Schemas(Vec<NamedItem>),
    Tables(Vec<TableInfo>),
    Routines(Vec<RoutineInfo>),
    Columns(Vec<ColumnInfo>),
    Indexes(Vec<IndexInfo>),
    ForeignKeys(Vec<ForeignKeyInfo>),
    Objects(Vec<SchemaObject>),
}

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum SchemaKey {
    Schemas,
    Tables(String),
    Routines(String),
    Columns(String, String),
    Indexes(String, String),
    ForeignKeys(String, String),
    /// Sequences, types, synonyms and triggers.
    Objects(String),
    /// Every schema's tables in one request (for the filter); the result is
    /// stored per schema, and this key only marks the batch as done.
    AllTables,
    /// Every schema's routines in one request, like [`Self::AllTables`].
    AllRoutines,
    /// Every schema's [`Self::Objects`] in one request.
    AllObjects,
}

impl SchemaKey {
    /// The batch request that also fetches this key, if any.
    fn batch(&self) -> Option<SchemaKey> {
        match self {
            SchemaKey::Tables(_) => Some(SchemaKey::AllTables),
            SchemaKey::Routines(_) => Some(SchemaKey::AllRoutines),
            SchemaKey::Objects(_) => Some(SchemaKey::AllObjects),
            _ => None,
        }
    }
}

pub struct SchemaMsg {
    pub connection: Uuid,
    pub key: SchemaKey,
    pub result: Result<SchemaData, String>,
}

/// The groups a schema's tables are listed under.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Group {
    Tables,
    Views,
}

impl Group {
    const ALL: [Group; 2] = [Group::Tables, Group::Views];

    fn of(kind: TableKind) -> Group {
        match kind {
            TableKind::Table => Group::Tables,
            TableKind::View | TableKind::MaterializedView => Group::Views,
        }
    }

    fn index(self) -> usize {
        Group::ALL.iter().position(|g| *g == self).unwrap_or(0)
    }

    fn label(self) -> &'static str {
        match self {
            Group::Tables => "Tables",
            Group::Views => "Views",
        }
    }
}

/// What one schema node lists under the current filter. Built once per
/// filter value and cache revision, not every frame: with thousands of
/// tables, lowercasing and filtering every name each frame is what made a
/// large schema slow to draw.
struct SchemaView {
    filter: String,
    revision: u64,
    /// Indices into the schema's table list per [`Group`]; `None` until the
    /// tables are loaded.
    groups: Option<[Rc<Vec<usize>>; 2]>,
    /// Tables listed only because something inside them matches: a loaded
    /// column, or one of their partitions.
    inner_hits: Rc<HashSet<usize>>,
    /// PostgreSQL partitions, listed under their parent table (index into
    /// the table list) instead of with the tables.
    partitions: Rc<HashMap<usize, Vec<usize>>>,
    /// Indices into the schema's routine list; `None` until loaded.
    routines: Option<Rc<Vec<usize>>>,
    /// Indices into the schema's sequences, types and synonyms (triggers are
    /// shown under their table); `None` until loaded (or not served).
    objects: Option<Rc<Vec<usize>>>,
    /// The engine has no routines (SQLite).
    no_routines: bool,
}

impl SchemaView {
    fn build(
        map: Option<&HashMap<SchemaKey, Load<SchemaData>>>,
        schema: &str,
        filter: &str,
        no_routines: bool,
        revision: u64,
    ) -> Self {
        let hit = |name: &str| filter.is_empty() || name.to_lowercase().contains(filter);
        let ready = |k: &SchemaKey| match map.and_then(|m| m.get(k)) {
            Some(Load::Ready(d)) => Some(d),
            _ => None,
        };
        // Tables with a loaded column that matches.
        let mut by_column: HashSet<&str> = HashSet::new();
        if !filter.is_empty()
            && let Some(m) = map
        {
            for (k, v) in m {
                if let (SchemaKey::Columns(s, t), Load::Ready(SchemaData::Columns(cols))) = (k, v)
                    && s == schema
                    && cols.iter().any(|c| hit(&c.name))
                {
                    by_column.insert(t);
                }
            }
        }
        let mut inner_hits = HashSet::new();
        let mut partitions: HashMap<usize, Vec<usize>> = HashMap::new();
        let groups = match ready(&SchemaKey::Tables(schema.to_string())) {
            Some(SchemaData::Tables(ts)) => {
                let index: HashMap<&str, usize> = ts
                    .iter()
                    .enumerate()
                    .map(|(i, t)| (t.name.as_str(), i))
                    .collect();
                let parent = |t: &TableInfo| t.partition_of.as_deref().and_then(|p| index.get(p));
                for (i, t) in ts.iter().enumerate() {
                    if let Some(&p) = parent(t) {
                        partitions.entry(p).or_default().push(i);
                    }
                }
                let hits = |t: &TableInfo| hit(&t.name) || by_column.contains(t.name.as_str());
                let mut groups: [Vec<usize>; 2] = Default::default();
                for (i, t) in ts.iter().enumerate() {
                    if parent(t).is_some() {
                        continue;
                    }
                    // A parent with a matching partition (at any depth).
                    let mut inner = false;
                    let mut stack: Vec<usize> = partitions.get(&i).cloned().unwrap_or_default();
                    while let Some(c) = stack.pop() {
                        if hits(&ts[c]) {
                            inner = true;
                            break;
                        }
                        stack.extend(partitions.get(&c).into_iter().flatten());
                    }
                    let by_name = hit(&t.name);
                    if by_name || by_column.contains(t.name.as_str()) || inner {
                        if !by_name {
                            inner_hits.insert(i);
                        }
                        groups[Group::of(t.kind).index()].push(i);
                    }
                }
                Some(groups.map(Rc::new))
            }
            _ => None,
        };
        let objects = match ready(&SchemaKey::Objects(schema.to_string())) {
            Some(SchemaData::Objects(os)) => Some(Rc::new(
                os.iter()
                    .enumerate()
                    .filter(|(_, o)| o.kind != SchemaObjectKind::Trigger && hit(&o.name))
                    .map(|(i, _)| i)
                    .collect(),
            )),
            _ => None,
        };
        let routines = match ready(&SchemaKey::Routines(schema.to_string())) {
            Some(SchemaData::Routines(rs)) => Some(Rc::new(
                rs.iter()
                    .enumerate()
                    .filter(|(_, r)| hit(&r.name))
                    .map(|(i, _)| i)
                    .collect(),
            )),
            _ => None,
        };
        SchemaView {
            filter: filter.to_string(),
            revision,
            groups,
            inner_hits: Rc::new(inner_hits),
            partitions: Rc::new(partitions),
            routines,
            objects,
            no_routines,
        }
    }

    /// Whether anything in the schema matches the filter: `None` while that
    /// is not known yet (not loaded).
    fn matched(&self) -> Option<bool> {
        if self.filter.is_empty() {
            return Some(true);
        }
        let tables = self
            .groups
            .as_ref()
            .map(|g| g.iter().any(|v| !v.is_empty()));
        let routines = if self.no_routines {
            Some(false)
        } else {
            self.routines.as_ref().map(|r| !r.is_empty())
        };
        // Objects only add matches: an older service doesn't list them.
        let objects = self.objects.as_ref().is_some_and(|o| !o.is_empty());
        match (tables, routines) {
            _ if objects => Some(true),
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), Some(false)) => Some(false),
            _ => None,
        }
    }
}

#[derive(Default)]
pub struct SchemaTree {
    data: HashMap<Uuid, HashMap<SchemaKey, Load<SchemaData>>>,
    pub filter: String,
    /// A connection or folder being renamed in place.
    pub rename: Option<crate::folders::Rename>,
    /// Bumped whenever `data` changes; [`SchemaView`]s of an older revision
    /// are rebuilt.
    revision: u64,
    views: HashMap<Uuid, HashMap<String, SchemaView>>,
    /// Nodes already opened for `revealed_for`: the filter opens a node with
    /// a match once, and leaves it alone after that (so it can be closed).
    revealed: HashSet<egui::Id>,
    revealed_for: String,
    /// Height of a collapsed table row and of a routine row, measured while
    /// drawing; rows outside the visible area are skipped by this much.
    table_step: f32,
    leaf_step: f32,
    /// The tables drawn open, per (connection, schema): these are drawn even
    /// when off screen, being taller than a row.
    open_tables: HashMap<(Uuid, String), HashSet<String>>,
    /// Tabs that ran schema-changing SQL inside a transaction still open,
    /// and their connection: its tree is reloaded when the transaction ends.
    ddl_pending: HashMap<u64, Uuid>,
    /// The connection the selected row belongs to.
    selected: Option<Uuid>,
    /// The tree was clicked after the last switch to another tab or use of
    /// the editor.
    in_use: bool,
    /// The active tab in the last frame.
    active_tab: Option<u64>,
}

impl SchemaTree {
    /// The connection of the selected row, if it can be queried.
    fn selected_connection(&self, service: &crate::app::Service) -> Option<Uuid> {
        service
            .connection(self.selected?)
            .filter(|c| c.engine != sqail_client::proto::Engine::Unknown)
            .map(|c| c.id)
    }

    /// The connection of the selected row, while the tree is what was used
    /// last (not a tab).
    pub fn connection_in_use(&self, service: &crate::app::Service) -> Option<Uuid> {
        self.selected_connection(service).filter(|_| self.in_use)
    }

    /// End of a frame: the active tab, and whether its editor has the focus.
    pub fn tab_seen(&mut self, active: Option<u64>, editing: bool) {
        if editing || active != self.active_tab {
            self.in_use = false;
        }
        self.active_tab = active;
    }

    /// Note a click on a row drawn since the last call, as one of `conn`.
    fn note_click(&mut self, ui: &egui::Ui, conn: Option<Uuid>) {
        if ui
            .data_mut(|d| d.remove_temp::<bool>(clicked_id()))
            .is_some()
        {
            self.selected = conn;
            self.in_use = conn.is_some();
        }
    }

    pub fn apply(&mut self, m: SchemaMsg) {
        self.revision += 1;
        let entry = self.data.entry(m.connection).or_default();
        match (m.key, m.result) {
            // A batch: store each schema's part as if it was fetched alone.
            (
                key @ (SchemaKey::AllTables | SchemaKey::AllRoutines | SchemaKey::AllObjects),
                Ok(d),
            ) => {
                let schemas: Vec<String> = match entry.get(&SchemaKey::Schemas) {
                    Some(Load::Ready(SchemaData::Schemas(s))) => {
                        s.iter().map(|n| n.name.clone()).collect()
                    }
                    _ => Vec::new(),
                };
                match d {
                    SchemaData::Tables(ts) => {
                        let mut per: HashMap<String, Vec<TableInfo>> =
                            schemas.into_iter().map(|s| (s, Vec::new())).collect();
                        for t in ts {
                            per.entry(t.schema.clone().unwrap_or_default())
                                .or_default()
                                .push(t);
                        }
                        for (s, ts) in per {
                            entry.insert(SchemaKey::Tables(s), Load::Ready(SchemaData::Tables(ts)));
                        }
                        entry.insert(key, Load::Ready(SchemaData::Tables(Vec::new())));
                    }
                    SchemaData::Routines(rs) => {
                        let mut per: HashMap<String, Vec<RoutineInfo>> =
                            schemas.into_iter().map(|s| (s, Vec::new())).collect();
                        for r in rs {
                            per.entry(r.schema.clone().unwrap_or_default())
                                .or_default()
                                .push(r);
                        }
                        for (s, rs) in per {
                            entry.insert(
                                SchemaKey::Routines(s),
                                Load::Ready(SchemaData::Routines(rs)),
                            );
                        }
                        entry.insert(key, Load::Ready(SchemaData::Routines(Vec::new())));
                    }
                    SchemaData::Objects(os) => {
                        let mut per: HashMap<String, Vec<SchemaObject>> =
                            schemas.into_iter().map(|s| (s, Vec::new())).collect();
                        for o in os {
                            per.entry(o.schema.clone().unwrap_or_default())
                                .or_default()
                                .push(o);
                        }
                        for (s, os) in per {
                            entry.insert(
                                SchemaKey::Objects(s),
                                Load::Ready(SchemaData::Objects(os)),
                            );
                        }
                        entry.insert(key, Load::Ready(SchemaData::Objects(Vec::new())));
                    }
                    other => {
                        entry.insert(key, Load::Ready(other));
                    }
                }
            }
            (key, result) => {
                entry.insert(
                    key,
                    match result {
                        Ok(d) => Load::Ready(d),
                        Err(e) => Load::Failed(e),
                    },
                );
            }
        }
    }

    pub fn invalidate(&mut self, conn: Uuid) {
        self.revision += 1;
        self.data.remove(&conn);
        self.views.remove(&conn);
    }

    /// Forget what is cached about one schema: its tables, routines and
    /// their details.
    pub fn invalidate_schema(&mut self, conn: Uuid, schema: &str) {
        self.revision += 1;
        if let Some(m) = self.data.get_mut(&conn) {
            m.retain(|k, _| match k {
                SchemaKey::Tables(s) | SchemaKey::Routines(s) | SchemaKey::Objects(s) => {
                    s != schema
                }
                SchemaKey::Columns(s, _)
                | SchemaKey::Indexes(s, _)
                | SchemaKey::ForeignKeys(s, _) => s != schema,
                _ => true,
            });
        }
    }

    /// Forget one table's columns, indexes and foreign keys (not the
    /// schema's table list).
    pub fn invalidate_table_details(&mut self, conn: Uuid, schema: &str, table: &str) {
        self.revision += 1;
        if let Some(m) = self.data.get_mut(&conn) {
            m.retain(|k, _| match k {
                SchemaKey::Columns(s, t)
                | SchemaKey::Indexes(s, t)
                | SchemaKey::ForeignKeys(s, t) => !(s == schema && t == table),
                _ => true,
            });
        }
    }

    /// The keys cached (loaded, loading or failed) for `conn`.
    #[doc(hidden)]
    pub fn cached_keys(&self, conn: Uuid) -> Vec<SchemaKey> {
        self.data
            .get(&conn)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default()
    }

    /// Start a new filter value: every node with a match may be opened once.
    fn filter_changed(&mut self) {
        if self.filter != self.revealed_for {
            self.revealed.clear();
            self.revealed_for = self.filter.clone();
        }
    }

    /// `Some(true)` the first time a node with a match is drawn under the
    /// current filter: open it, even if it was closed before.
    fn reveal(&mut self, id: egui::Id, hit: bool) -> Option<bool> {
        (hit && !self.filter.is_empty() && self.revealed.insert(id)).then_some(true)
    }

    /// The schema node's filtered lists (`filter` lowercased).
    fn view(&mut self, conn: Uuid, schema: &str, filter: &str, no_routines: bool) -> &SchemaView {
        let revision = self.revision;
        let views = self.views.entry(conn).or_default();
        let stale = views
            .get(schema)
            .is_none_or(|v| v.revision != revision || v.filter != filter);
        if stale {
            let v = SchemaView::build(self.data.get(&conn), schema, filter, no_routines, revision);
            views.insert(schema.to_string(), v);
        }
        &views[schema]
    }

    /// Whether anything cached for `conn` matches the filter; never loads.
    fn conn_matched(&mut self, conn: Uuid, no_routines: bool, filter: &str) -> bool {
        self.schema_names(conn)
            .iter()
            .any(|s| self.view(conn, s, filter, no_routines).matched() == Some(true))
    }

    /// Forget what is cached about one table (and its schema's table list).
    pub fn invalidate_table(&mut self, conn: Uuid, schema: &str, table: &str) {
        self.revision += 1;
        if let Some(m) = self.data.get_mut(&conn) {
            m.retain(|k, _| match k {
                SchemaKey::Tables(s) => s != schema,
                SchemaKey::Columns(s, t)
                | SchemaKey::Indexes(s, t)
                | SchemaKey::ForeignKeys(s, t) => !(s == schema && t == table),
                _ => true,
            });
        }
    }

    pub fn clear(&mut self) {
        self.revision += 1;
        self.data.clear();
        self.views.clear();
    }

    pub fn retain(&mut self, conns: &[Connection]) {
        self.revision += 1;
        self.data.retain(|id, _| conns.iter().any(|c| c.id == *id));
        self.views.retain(|id, _| conns.iter().any(|c| c.id == *id));
    }

    /// Names of the schemas already loaded for `conn`.
    pub fn schema_names(&self, conn: Uuid) -> Vec<String> {
        match self.ready(conn, &SchemaKey::Schemas) {
            Some(SchemaData::Schemas(s)) => s.iter().map(|n| n.name.clone()).collect(),
            _ => Vec::new(),
        }
    }

    /// Every table/view loaded for `conn`: (schema, table).
    pub fn loaded_tables(&self, conn: Uuid) -> Vec<(String, TableInfo)> {
        let Some(map) = self.data.get(&conn) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for (k, v) in map {
            if let (SchemaKey::Tables(s), Load::Ready(SchemaData::Tables(ts))) = (k, v) {
                out.extend(ts.iter().map(|t| (s.clone(), t.clone())));
            }
        }
        out.sort_by(|a, b| (&a.0, &a.1.name).cmp(&(&b.0, &b.1.name)));
        out
    }

    /// Start loading `key` unless it is cached or in flight.
    pub fn ensure(
        &mut self,
        client: &Option<Client>,
        worker: &crate::worker::Worker,
        conn: Uuid,
        key: SchemaKey,
    ) {
        let _ = self.get(client, worker, conn, key);
    }

    fn ready(&self, conn: Uuid, key: &SchemaKey) -> Option<&SchemaData> {
        match self.data.get(&conn)?.get(key)? {
            Load::Ready(d) => Some(d),
            _ => None,
        }
    }

    /// The cached value, or start loading it.
    fn get(
        &mut self,
        app_client: &Option<Client>,
        worker: &crate::worker::Worker,
        conn: Uuid,
        key: SchemaKey,
    ) -> Option<&Load<SchemaData>> {
        let entry = self.data.entry(conn).or_default();
        if !entry.contains_key(&key) {
            // Its batch is on the way: wait for that instead.
            if key
                .batch()
                .is_some_and(|b| matches!(entry.get(&b), Some(Load::Loading)))
            {
                return None;
            }
            let client = app_client.clone()?;
            entry.insert(key.clone(), Load::Loading);
            let k = key.clone();
            worker.run(async move {
                let s = |x: &String| x.clone();
                let result = match &k {
                    SchemaKey::Schemas => client.schemas(conn).await.map(SchemaData::Schemas),
                    SchemaKey::Tables(sc) => client
                        .tables(conn, Some(&s(sc)))
                        .await
                        .map(SchemaData::Tables),
                    SchemaKey::Routines(sc) => client
                        .routines(conn, Some(&s(sc)))
                        .await
                        .map(SchemaData::Routines),
                    SchemaKey::Columns(sc, t) => client
                        .columns(conn, Some(sc), t)
                        .await
                        .map(SchemaData::Columns),
                    SchemaKey::Indexes(sc, t) => client
                        .indexes(conn, Some(sc), t)
                        .await
                        .map(SchemaData::Indexes),
                    SchemaKey::ForeignKeys(sc, t) => client
                        .foreign_keys(conn, Some(sc), t)
                        .await
                        .map(SchemaData::ForeignKeys),
                    SchemaKey::AllTables => client.tables(conn, None).await.map(SchemaData::Tables),
                    SchemaKey::AllRoutines => {
                        client.routines(conn, None).await.map(SchemaData::Routines)
                    }
                    SchemaKey::Objects(sc) => client
                        .objects(conn, Some(sc))
                        .await
                        .map(SchemaData::Objects),
                    SchemaKey::AllObjects => {
                        client.objects(conn, None).await.map(SchemaData::Objects)
                    }
                };
                Msg::Schema(SchemaMsg {
                    connection: conn,
                    key: k,
                    result: result.map_err(|e| e.to_string()),
                })
            });
        }
        self.data.get(&conn).and_then(|m| m.get(&key))
    }
}

/// Requests from the tree to the app (applied after drawing).
enum Action {
    Import {
        conn: Uuid,
        schema: String,
        table: String,
    },
    NewTab(Uuid),
    /// The connection form, optionally for a new connection in a folder.
    NewConnection(Option<String>),
    NewFolder,
    DeleteFolder(String),
    StartRename(RenameTarget, String),
    CommitRename,
    CancelRename,
    Move {
        conn: Uuid,
        folder: Option<String>,
    },
    Edit(Uuid),
    Duplicate(Uuid),
    DiscoverAzure(Uuid),
    Delete(Uuid, String),
    Test(Uuid),
    Refresh(Uuid),
    RefreshSchema {
        conn: Uuid,
        schema: String,
    },
    RefreshTable {
        conn: Uuid,
        schema: String,
        table: String,
    },
    SelectTop {
        conn: Uuid,
        schema: String,
        table: String,
    },
    Ddl {
        conn: Uuid,
        schema: String,
        name: String,
        /// A routine: script it as a change of the existing one.
        alter: Option<sqail_client::proto::Engine>,
        /// PostgreSQL: script just this overload.
        arguments: Option<String>,
    },
    Copy(String),
    Design {
        conn: Uuid,
        schema: String,
        table: String,
    },
    NewTable {
        conn: Uuid,
        schema: Option<String>,
    },
    DropTable {
        conn: Uuid,
        engine: sqail_client::proto::Engine,
        schema: String,
        table: String,
        kind: DropKind,
    },
}

pub fn sidebar_ui(ui: &mut egui::Ui, app: &mut SqailApp) {
    let mut actions = Vec::new();
    let connected = app.service.status == ServiceStatus::Connected;
    ui.horizontal(|ui| {
        ui.heading("Connections");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .add_enabled(connected, egui::Button::new("⟳").small())
                .on_hover_text("Refresh")
                .clicked()
            {
                app.refresh_connections();
                app.schema.clear();
            }
        });
    });
    // The tree's toolbar.
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let key = app.keymap.label(ui.ctx(), crate::commands::Command::NewTab);
        if ui
            .add(egui::Button::new("+ Query").small())
            .on_hover_text(format!("New query tab on the selected connection ({key})"))
            .clicked()
        {
            let conn = app.schema.selected_connection(&app.service);
            app.new_tab(conn);
        }
        if ui
            .add_enabled(connected, egui::Button::new("+ Connection").small())
            .on_hover_text("New connection")
            .clicked()
        {
            actions.push(Action::NewConnection(None));
        }
        if ui
            .add_enabled(connected, egui::Button::new("+ Folder").small())
            .on_hover_text("New folder: drag connections into it")
            .clicked()
        {
            actions.push(Action::NewFolder);
        }
    });
    ui.add(
        egui::TextEdit::singleline(&mut app.schema.filter)
            .hint_text("Filter tables, stored procs, columns…")
            .desired_width(f32::INFINITY),
    );
    app.schema.filter_changed();
    ui.separator();

    // Toolbar actions apply even when the tree below has nothing to show.
    tree(ui, app, connected, &mut actions);
    for a in actions {
        apply(app, a, ui.ctx());
    }
}

/// The connections and folders, or why there are none.
fn tree(ui: &mut egui::Ui, app: &mut SqailApp, connected: bool, actions: &mut Vec<Action>) {
    if !connected {
        ui.label(RichText::new("Not connected to a service.").weak());
        if ui.button("Connect to a service…").clicked() {
            app.dialog = Dialog::Welcome(Default::default());
        }
        return;
    }
    let folders = crate::folders::all_folders(app);
    if app.service.connections.is_empty() && folders.is_empty() {
        ui.label(RichText::new("No connections yet.").weak());
        if ui.button("Add a connection…").clicked() {
            app.dialog = Dialog::Connection(Box::new(ConnForm::new_default()));
        }
        return;
    }

    let dark = ui.visuals().dark_mode;
    let connections = app.service.connections.clone();
    let client = app.service.client.clone();
    let filter = app.schema.filter.to_lowercase();
    // Dragging a connection that is in a folder: offer to take it out.
    let dragging = egui::DragAndDrop::payload::<ConnDrag>(ui.ctx())
        .and_then(|d| connections.iter().find(|c| c.id == d.0))
        .is_some_and(|c| c.folder.is_some());
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // What is on screen, for skipping rows that are not (see
            // `lazy_rows`).
            ui.ctx()
                .data_mut(|d| d.insert_temp(viewport_id(), ui.clip_rect()));
            // Connections without a folder first, then the folders.
            for c in connections.iter().filter(|c| c.folder.is_none()) {
                connection_node(
                    ui,
                    app_ref(app, &folders),
                    &client,
                    c,
                    &filter,
                    dark,
                    actions,
                );
            }
            for name in &folders {
                let members: Vec<&Connection> = connections
                    .iter()
                    .filter(|c| c.folder.as_deref() == Some(name.as_str()))
                    .collect();
                folder_node(
                    ui, app, &folders, name, &members, &client, &filter, dark, actions,
                );
            }
            if dragging {
                ui.add_space(6.0);
                let (_, dropped) = ui.dnd_drop_zone::<ConnDrag, ()>(
                    egui::Frame::group(ui.style()).inner_margin(6),
                    |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Drop here to take it out of its folder").weak());
                    },
                );
                if let Some(d) = dropped {
                    actions.push(Action::Move {
                        conn: d.0,
                        folder: None,
                    });
                }
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn folder_node(
    ui: &mut egui::Ui,
    app: &mut SqailApp,
    folders: &[String],
    name: &str,
    members: &[&Connection],
    client: &Option<Client>,
    filter: &str,
    dark: bool,
    actions: &mut Vec<Action>,
) {
    let target = RenameTarget::Folder(name.to_string());
    if let Some(r) = app.schema.rename.as_mut().filter(|r| r.target == target) {
        rename_field(ui, r, actions);
        return;
    }
    let hit = !filter.is_empty()
        && members.iter().any(|c| {
            app.schema.conn_matched(
                c.id,
                c.engine == sqail_client::proto::Engine::Sqlite,
                filter,
            )
        });
    let salt = ("folder", name);
    let open = app.schema.reveal(header_id(ui, salt), hit);
    let header = tree_header(
        ui,
        CollapsingHeader::new(RichText::new(name).strong())
            .id_salt(salt)
            .default_open(true)
            .open(open),
        |ui| {
            if members.is_empty() {
                ui.label(RichText::new("Empty: drag connections here").weak().small());
            }
            for c in members {
                connection_node(ui, app_ref(app, folders), client, c, filter, dark, actions);
            }
        },
    );
    // The folder's own row: its connections noted theirs.
    app.schema.note_click(ui, None);
    let resp = &header.header_response;
    if let Some(conn) = conn_drop(ui, resp) {
        actions.push(Action::Move {
            conn,
            folder: Some(name.to_string()),
        });
    }
    resp.context_menu(|ui| {
        if ui.button("New connection here…").clicked() {
            actions.push(Action::NewConnection(Some(name.to_string())));
            ui.close();
        }
        if ui.button("Rename").clicked() {
            actions.push(Action::StartRename(target.clone(), name.to_string()));
            ui.close();
        }
        if members.is_empty() && ui.button("Delete folder").clicked() {
            actions.push(Action::DeleteFolder(name.to_string()));
            ui.close();
        }
    });
}

/// The in-place rename field. Enter or clicking elsewhere saves; Esc cancels.
fn rename_field(ui: &mut egui::Ui, r: &mut Rename, actions: &mut Vec<Action>) {
    let id = egui::Id::unique("tree_rename");
    let mut out = egui::TextEdit::singleline(&mut r.text)
        .id(id)
        .desired_width(f32::INFINITY)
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
    } else if out.response.lost_focus() {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            actions.push(Action::CancelRename);
        } else {
            actions.push(Action::CommitRename);
        }
    }
}

/// While a connection is dragged over `resp`, outline it; the connection
/// dropped on it.
fn conn_drop(ui: &egui::Ui, resp: &egui::Response) -> Option<Uuid> {
    if resp.dnd_hover_payload::<ConnDrag>().is_some() {
        ui.painter().rect_stroke(
            resp.rect.expand(2.0),
            4.0,
            egui::Stroke::new(1.5, theme::accent(ui.visuals().dark_mode)),
            egui::StrokeKind::Outside,
        );
    }
    resp.dnd_release_payload::<ConnDrag>().map(|d| d.0)
}

/// The parts of the app the tree needs while drawing.
struct TreeCtx<'a> {
    schema: &'a mut SchemaTree,
    worker: &'a crate::worker::Worker,
    /// Every folder, for “Move to folder”.
    folders: &'a [String],
}

fn app_ref<'a>(app: &'a mut SqailApp, folders: &'a [String]) -> TreeCtx<'a> {
    TreeCtx {
        schema: &mut app.schema,
        worker: &app.worker,
        folders,
    }
}

/// A profile whose engine is newer than this build: listed, but it can't be
/// opened, edited or queried here; only deleted.
fn unsupported_connection_node(
    ui: &mut egui::Ui,
    c: &Connection,
    title: RichText,
    color: Color32,
    actions: &mut Vec<Action>,
) {
    let select = Row::begin(ui, ("unsupported", c.id));
    let row = ui
        .horizontal(|ui| {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            ui.painter().circle_filled(rect.center(), 4.0, color);
            ui.add(egui::Label::new(title.weak()).selectable(false));
            ui.add(
                egui::Label::new(
                    RichText::new("not supported by this sqail version")
                        .weak()
                        .small(),
                )
                .selectable(false),
            );
        })
        .response;
    // Clickable, so the right-click menu opens.
    let row = ui.interact(row.rect, row.id, egui::Sense::click());
    let row = select.end(ui, row);
    row.on_hover_text(format!(
        "Engine '{}' is not supported by this sqail version. Update sqail to use this connection.",
        c.params.engine_name()
    ))
    .context_menu(|ui| {
        if ui.button("Delete…").clicked() {
            actions.push(Action::Delete(c.id, c.name.clone()));
            ui.close();
        }
    });
}

fn connection_node(
    ui: &mut egui::Ui,
    t: TreeCtx<'_>,
    client: &Option<Client>,
    c: &Connection,
    filter: &str,
    dark: bool,
    actions: &mut Vec<Action>,
) {
    let TreeCtx {
        schema,
        worker,
        folders,
    } = t;
    let t = TreeCtx {
        schema: &mut *schema,
        worker,
        folders,
    };
    connection_rows(ui, t, client, c, filter, dark, actions);
    schema.note_click(ui, Some(c.id));
}

fn connection_rows(
    ui: &mut egui::Ui,
    mut t: TreeCtx<'_>,
    client: &Option<Client>,
    c: &Connection,
    filter: &str,
    dark: bool,
    actions: &mut Vec<Action>,
) {
    if let Some(r) = t
        .schema
        .rename
        .as_mut()
        .filter(|r| r.target == RenameTarget::Connection(c.id))
    {
        rename_field(ui, r, actions);
        return;
    }
    let color = c
        .color
        .as_deref()
        .and_then(theme::parse_hex)
        .unwrap_or(theme::accent(dark));
    let mut title = RichText::new(c.name.as_str()).strong();
    if c.read_only {
        title = title.italics();
    }
    let engine = match c.engine {
        sqail_client::proto::Engine::Postgres => "pg",
        sqail_client::proto::Engine::Mssql => "mssql",
        sqail_client::proto::Engine::Sqlite => "sqlite",
        sqail_client::proto::Engine::Unknown => {
            unsupported_connection_node(ui, c, title, color, actions);
            return;
        }
    };
    let sqlite = c.engine == sqail_client::proto::Engine::Sqlite;
    let salt = ("conn", c.id);
    let hit = !filter.is_empty() && t.schema.conn_matched(c.id, sqlite, filter);
    let open = t.schema.reveal(header_id(ui, salt), hit);
    let header = tree_header(
        ui,
        CollapsingHeader::new(title).id_salt(salt).open(open).icon(
            move |ui, openness, response| {
                let center = response.rect.center();
                ui.painter().circle_filled(center, 4.0 + openness, color);
            },
        ),
        |ui| {
            let id = c.id;
            let loaded = t.schema.get(client, t.worker, id, SchemaKey::Schemas);
            let schemas: Vec<String> = match loaded {
                Some(Load::Ready(SchemaData::Schemas(s))) => {
                    s.iter().map(|n| n.name.clone()).collect()
                }
                Some(Load::Failed(e)) => {
                    ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e.clone());
                    return;
                }
                _ => {
                    ui.spinner();
                    return;
                }
            };
            let single = schemas.len() == 1;
            // Filtering many schemas: fetch every schema's tables and
            // routines in one request each, not one per schema. (SQLite
            // lists one attached database per request.)
            if !filter.is_empty() && !single && !sqlite {
                t.schema.ensure(client, t.worker, id, SchemaKey::AllTables);
                t.schema
                    .ensure(client, t.worker, id, SchemaKey::AllRoutines);
                t.schema.ensure(client, t.worker, id, SchemaKey::AllObjects);
            }
            for schema in schemas {
                if single {
                    schema_children(ui, &mut t, client, id, c.engine, &schema, filter, actions);
                    continue;
                }
                // Hide a schema known to have no match.
                let matched = t.schema.view(id, &schema, filter, sqlite).matched();
                if matched == Some(false) {
                    continue;
                }
                let salt = ("schema", id, &schema);
                let open = t.schema.reveal(header_id(ui, salt), matched == Some(true));
                tree_header(
                    ui,
                    CollapsingHeader::new(schema.clone())
                        .id_salt(salt)
                        .open(open),
                    |ui| {
                        schema_children(ui, &mut t, client, id, c.engine, &schema, filter, actions)
                    },
                )
                .header_response
                .context_menu(|ui| refresh_schema_item(ui, id, &schema, actions));
            }
        },
    );
    header.header_response.clone().on_hover_text(format!(
        "{engine}{}{}",
        c.environment
            .as_deref()
            .map(|e| format!(" · {e}"))
            .unwrap_or_default(),
        if c.read_only { " · read-only" } else { "" }
    ));
    header.header_response.context_menu(|ui| {
        if ui.button("New query tab").clicked() {
            actions.push(Action::NewTab(c.id));
            ui.close();
        }
        if ui.button("Edit…").clicked() {
            actions.push(Action::Edit(c.id));
            ui.close();
        }
        if ui.button("Rename").clicked() {
            actions.push(Action::StartRename(
                RenameTarget::Connection(c.id),
                c.name.clone(),
            ));
            ui.close();
        }
        if ui.button("Duplicate…").clicked() {
            actions.push(Action::Duplicate(c.id));
            ui.close();
        }
        ui.menu_button("Move to folder", |ui| {
            if c.folder.is_some() && ui.button("(no folder)").clicked() {
                actions.push(Action::Move {
                    conn: c.id,
                    folder: None,
                });
                ui.close();
            }
            for f in t.folders {
                if c.folder.as_deref() != Some(f.as_str()) && ui.button(f).clicked() {
                    actions.push(Action::Move {
                        conn: c.id,
                        folder: Some(f.clone()),
                    });
                    ui.close();
                }
            }
        });
        if ui.button("Test").clicked() {
            actions.push(Action::Test(c.id));
            ui.close();
        }
        if ui.button("Refresh schema").clicked() {
            actions.push(Action::Refresh(c.id));
            ui.close();
        }
        if !c.read_only && ui.button("New table…").clicked() {
            actions.push(Action::NewTable {
                conn: c.id,
                schema: None,
            });
            ui.close();
        }
        if let sqail_client::proto::ConnectionParams::Mssql(p) = &c.params
            && p.auth.can_discover_azure()
            && ui
                .button("Discover Azure databases…")
                .on_hover_text("Add the databases in the Azure subscriptions this sign-in can read")
                .clicked()
        {
            actions.push(Action::DiscoverAzure(c.id));
            ui.close();
        }
        ui.separator();
        if ui.button("Delete…").clicked() {
            actions.push(Action::Delete(c.id, c.name.clone()));
            ui.close();
        }
    });
    if header.header_response.double_clicked() {
        actions.push(Action::Edit(c.id));
    }
    // Drag the row onto a folder (or a connection in one) to move it there.
    let row = &header.header_response;
    let drag = ui.interact(row.rect, row.id, egui::Sense::click_and_drag());
    if drag.dragged()
        && let Some(pos) = ui.ctx().pointer_latest_pos()
    {
        egui::Area::new(egui::Id::unique("conn_drag_label"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(pos + egui::vec2(14.0, 10.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(c.name.as_str());
                });
            });
    }
    drag.dnd_set_drag_payload(ConnDrag(c.id));
    if let Some(conn) = conn_drop(ui, row)
        && conn != c.id
    {
        actions.push(Action::Move {
            conn,
            folder: c.folder.clone(),
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn schema_children(
    ui: &mut egui::Ui,
    t: &mut TreeCtx<'_>,
    client: &Option<Client>,
    conn: Uuid,
    engine: sqail_client::proto::Engine,
    schema: &str,
    filter: &str,
    actions: &mut Vec<Action>,
) {
    let tables_key = SchemaKey::Tables(schema.into());
    match t.schema.get(client, t.worker, conn, tables_key.clone()) {
        Some(Load::Ready(SchemaData::Tables(_))) => {}
        Some(Load::Failed(e)) => {
            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e.clone());
            return;
        }
        _ => {
            ui.spinner();
            return;
        }
    }
    // Sequences, types, synonyms and triggers (an older service has none).
    t.schema
        .ensure(client, t.worker, conn, SchemaKey::Objects(schema.into()));
    let sqlite = engine == sqail_client::proto::Engine::Sqlite;
    let view = t.schema.view(conn, schema, filter, sqlite);
    let groups = view.groups.clone().unwrap_or_default();
    let routines_view = view.routines.clone();
    let objects_view = view.objects.clone();
    let inner_hits = view.inner_hits.clone();
    for group in Group::ALL {
        let items = &groups[group.index()];
        // Views only when there are some; while filtering, only groups
        // with a match.
        if items.is_empty() && (group != Group::Tables || !filter.is_empty()) {
            continue;
        }
        let label = group.label();
        let salt = (label, conn, schema);
        let open = t.schema.reveal(header_id(ui, salt), !items.is_empty());
        let header = tree_header(
            ui,
            CollapsingHeader::new(format!("{label} ({})", items.len()))
                .id_salt(salt)
                .default_open(group == Group::Tables)
                .open(open),
            |ui| {
                let mut step = t.schema.table_step;
                let open_key = (conn, schema.to_string());
                let mut open_tables = t.schema.open_tables.remove(&open_key).unwrap_or_default();
                lazy_rows(ui, items.len(), &mut step, |ui, i, draw| {
                    let idx = items[i];
                    let Some(SchemaData::Tables(ts)) = t.schema.ready(conn, &tables_key) else {
                        return false;
                    };
                    let Some(table) = ts.get(idx) else {
                        return false;
                    };
                    let column_hit = !filter.is_empty() && inner_hits.contains(&idx);
                    if !draw {
                        // Drawn even when off screen: open (taller than a
                        // row), or about to be opened by the filter.
                        return open_tables.contains(table.name.as_str())
                            || (column_hit
                                && !t.schema.revealed.contains(&header_id(
                                    ui,
                                    ("table", conn, schema, &table.name),
                                )));
                    }
                    let table = table.clone();
                    let id = header_id(ui, ("table", conn, schema, &table.name));
                    let open = t.schema.reveal(id, column_hit);
                    let node = Node {
                        conn,
                        engine,
                        schema,
                        index: idx,
                    };
                    if table_node(ui, t, client, &node, &table, open, actions) {
                        open_tables.insert(table.name);
                    } else {
                        open_tables.remove(&table.name);
                    }
                    false
                });
                if !open_tables.is_empty() {
                    t.schema.open_tables.insert(open_key, open_tables);
                }
                t.schema.table_step = step;
            },
        );
        header.header_response.context_menu(|ui| {
            if group == Group::Tables && ui.button("New table…").clicked() {
                actions.push(Action::NewTable {
                    conn,
                    schema: Some(schema.into()),
                });
                ui.close();
            }
            refresh_schema_item(ui, conn, schema, actions);
        });
    }
    if !sqlite {
        routines_group(
            ui,
            t,
            client,
            conn,
            engine,
            schema,
            filter,
            routines_view,
            actions,
        );
    }
    if let Some(items) = objects_view {
        objects_groups(ui, t, conn, engine, schema, &items, actions);
    }
}

/// Sequences, types and synonyms, one group per kind that has any.
fn objects_groups(
    ui: &mut egui::Ui,
    t: &mut TreeCtx<'_>,
    conn: Uuid,
    engine: sqail_client::proto::Engine,
    schema: &str,
    items: &[usize],
    actions: &mut Vec<Action>,
) {
    let Some(SchemaData::Objects(os)) = t.schema.ready(conn, &SchemaKey::Objects(schema.into()))
    else {
        return;
    };
    let os: Vec<SchemaObject> = items.iter().filter_map(|&i| os.get(i).cloned()).collect();
    for (kind, label, icon) in [
        (SchemaObjectKind::Sequence, "Sequences", "#"),
        (SchemaObjectKind::Type, "Types", "τ"),
        (SchemaObjectKind::Synonym, "Synonyms", "→"),
    ] {
        let list: Vec<&SchemaObject> = os.iter().filter(|o| o.kind == kind).collect();
        if list.is_empty() {
            continue;
        }
        let salt = (label, conn, schema);
        let open = t.schema.reveal(header_id(ui, salt), true);
        tree_header(
            ui,
            CollapsingHeader::new(format!("{label} ({})", list.len()))
                .id_salt(salt)
                .open(open),
            |ui| {
                for o in list {
                    object_row(ui, engine, schema, o, icon, actions);
                }
            },
        );
    }
}

/// A sequence, type, synonym or trigger: its name, what it is, and *Copy
/// name*.
fn object_row(
    ui: &mut egui::Ui,
    engine: sqail_client::proto::Engine,
    schema: &str,
    o: &SchemaObject,
    icon: &str,
    actions: &mut Vec<Action>,
) {
    let row = Row::begin(ui, ("object", icon, schema, &o.table, &o.name));
    let resp = ui
        .horizontal(|ui| {
            let resp = ui.selectable_label(false, format!("{icon} {}", o.name));
            if let Some(d) = &o.detail {
                ui.label(RichText::new(d).weak().small());
            }
            resp
        })
        .inner;
    let resp = row.end(ui, resp);
    resp.context_menu(|ui| {
        if ui.button("Copy name").clicked() {
            // A trigger's name is not schema-qualified on PostgreSQL.
            let name = if o.kind == SchemaObjectKind::Trigger
                && engine != sqail_client::proto::Engine::Mssql
            {
                sql::quote_ident(engine, &o.name)
            } else {
                sql::qualified_name(engine, Some(schema), &o.name)
            };
            actions.push(Action::Copy(name));
            ui.close();
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn routines_group(
    ui: &mut egui::Ui,
    t: &mut TreeCtx<'_>,
    client: &Option<Client>,
    conn: Uuid,
    engine: sqail_client::proto::Engine,
    schema: &str,
    filter: &str,
    routines_view: Option<Rc<Vec<usize>>>,
    actions: &mut Vec<Action>,
) {
    // While filtering, only with a match (once that is known).
    let hit = routines_view.as_ref().is_some_and(|r| !r.is_empty());
    if !filter.is_empty() && routines_view.is_some() && !hit {
        return;
    }
    let salt = ("routines", conn, schema);
    let open = t.schema.reveal(header_id(ui, salt), hit);
    tree_header(
        ui,
        CollapsingHeader::new("Stored Procs")
            .id_salt(salt)
            .open(open),
        |ui| {
            let key = SchemaKey::Routines(schema.into());
            match t.schema.get(client, t.worker, conn, key.clone()) {
                Some(Load::Ready(SchemaData::Routines(rs))) => {
                    if rs.is_empty() {
                        ui.label(RichText::new("none").weak());
                    }
                }
                Some(Load::Failed(e)) => {
                    ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e.clone());
                    return;
                }
                _ => {
                    ui.spinner();
                    return;
                }
            }
            // Loaded since the view was built: rebuilt next frame.
            let Some(items) = routines_view else {
                return;
            };
            let mut step = t.schema.leaf_step;
            lazy_rows(ui, items.len(), &mut step, |ui, i, draw| {
                if !draw {
                    return false;
                }
                let Some(SchemaData::Routines(rs)) = t.schema.ready(conn, &key) else {
                    return false;
                };
                let Some(r) = rs.get(items[i]) else {
                    return false;
                };
                routine_node(ui, conn, engine, schema, r, actions);
                false
            });
            t.schema.leaf_step = step;
        },
    )
    .header_response
    .context_menu(|ui| refresh_schema_item(ui, conn, schema, actions));
}

/// "Refresh" in a schema's (or its groups') menu.
fn refresh_schema_item(ui: &mut egui::Ui, conn: Uuid, schema: &str, actions: &mut Vec<Action>) {
    if ui
        .button("Refresh")
        .on_hover_text("Reload this schema's tables, views and stored procs")
        .clicked()
    {
        actions.push(Action::RefreshSchema {
            conn,
            schema: schema.into(),
        });
        ui.close();
    }
}

fn routine_node(
    ui: &mut egui::Ui,
    conn: Uuid,
    engine: sqail_client::proto::Engine,
    schema: &str,
    r: &RoutineInfo,
    actions: &mut Vec<Action>,
) {
    let icon = if r.kind == sqail_client::proto::RoutineKind::Procedure {
        "⚙"
    } else {
        "ƒ"
    };
    let kind = if r.kind == sqail_client::proto::RoutineKind::Procedure {
        ObjectKind::Procedure
    } else if r.table_valued {
        ObjectKind::TableFunction
    } else {
        ObjectKind::Function
    };
    // PostgreSQL: the argument types tell overloads apart.
    let arguments = r
        .arguments
        .clone()
        .filter(|_| engine == sqail_client::proto::Engine::Postgres);
    let label = match &arguments {
        Some(a) => format!("{icon} {}({a})", r.name),
        None => format!("{icon} {}", r.name),
    };
    let row = Row::begin(ui, ("routine", conn, schema, &label));
    let resp = ui
        .horizontal(|ui| {
            let resp = ui.selectable_label(false, label);
            if kind == ObjectKind::TableFunction {
                ui.label(RichText::new("table").weak().small());
            }
            resp
        })
        .inner;
    let resp = row.end(ui, resp);
    let resp = if kind == ObjectKind::TableFunction {
        resp.on_hover_text("Table-valued function: query it with SELECT * FROM name()")
    } else {
        resp
    };
    let name = r.name.clone();
    let item = DropItem {
        engine,
        schema: schema.into(),
        name: name.clone(),
        kind,
    };
    drag_source(ui, &resp, conn, item);
    resp.context_menu(|ui| {
        if ui.button("Script definition").clicked() {
            actions.push(Action::Ddl {
                conn,
                alter: Some(engine),
                schema: schema.into(),
                name: name.clone(),
                arguments: arguments.clone(),
            });
            ui.close();
        }
        if ui.button("Copy name").clicked() {
            actions.push(Action::Copy(sql::qualified_name(
                engine,
                Some(schema),
                &name,
            )));
            ui.close();
        }
        ui.separator();
        let (noun, kind) = if kind == ObjectKind::Procedure {
            (
                "procedure",
                DropKind::Procedure {
                    arguments: arguments.clone(),
                },
            )
        } else {
            (
                "function",
                DropKind::Function {
                    arguments: arguments.clone(),
                },
            )
        };
        if ui
            .button(
                RichText::new(format!("Drop {noun}…")).color(Color32::from_rgb(0xd6, 0x45, 0x45)),
            )
            .clicked()
        {
            actions.push(Action::DropTable {
                conn,
                engine,
                schema: schema.into(),
                table: name.clone(),
                kind,
            });
            ui.close();
        }
    });
}

/// The id egui gives a `CollapsingHeader` with `id_salt(salt)` drawn in `ui`.
fn header_id(ui: &egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug) -> egui::Id {
    ui.make_persistent_id(egui::IdSalt::new(salt))
}

/// Where the tree keeps its selected row.
fn selection_id() -> egui::Id {
    egui::Id::unique("schema_tree_selected")
}

/// Set when a row is clicked, until [`SchemaTree::note_click`] takes it.
fn clicked_id() -> egui::Id {
    egui::Id::unique("schema_tree_clicked")
}

/// A tree row that can be selected: a click (either button) anywhere on the
/// tree's full width selects it, and the selected row is drawn highlighted.
struct Row {
    /// Identifies the row across frames.
    key: egui::Id,
    /// Reserved below the row's own text; filled in by [`Row::end`].
    background: egui::layers::ShapeIdx,
}

impl Row {
    /// Call before drawing the row. `salt` must be unique within `ui`.
    fn begin(ui: &egui::Ui, salt: impl std::hash::Hash + std::fmt::Debug) -> Self {
        Self {
            key: header_id(ui, ("row", salt)),
            background: ui.painter().add(egui::Shape::Noop),
        }
    }

    /// Call after drawing the row, with its response. Returns the response
    /// over the tree's full width; use that one from here on.
    fn end(self, ui: &egui::Ui, resp: egui::Response) -> egui::Response {
        let rect = egui::Rect::from_x_y_ranges(ui.clip_rect().x_range(), resp.rect.y_range());
        // The same widget again, wider: a click beside the text is a click
        // on it. (`union`: egui wants one of the two to contain the other.)
        let resp = ui.interact(rect.union(resp.rect), resp.id, egui::Sense::click());
        if resp.clicked() || resp.secondary_clicked() {
            ui.data_mut(|d| {
                d.insert_temp(selection_id(), self.key);
                d.insert_temp(clicked_id(), true);
            });
        }
        if ui.data(|d| d.get_temp(selection_id())) != Some(self.key) {
            return resp;
        }
        // See-through, so weak text (column types) stays readable on it.
        let fill = ui.visuals().selection.bg_fill.gamma_multiply(0.5);
        let mut bar = rect;
        bar.set_width(3.0);
        let accent = theme::accent(ui.visuals().dark_mode);
        ui.painter().set(
            self.background,
            egui::Shape::Vec(vec![
                egui::Shape::rect_filled(rect, 0.0, fill),
                egui::Shape::rect_filled(bar, 0.0, accent),
            ]),
        );
        ui.ctx()
            .accesskit_node_builder(resp.id, |n| n.set_selected(true));
        resp
    }
}

/// Draw a [`CollapsingHeader`] whose header is a selectable [`Row`].
fn tree_header<R>(
    ui: &mut egui::Ui,
    header: CollapsingHeader,
    body: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::CollapsingResponse<R> {
    let background = ui.painter().add(egui::Shape::Noop);
    let mut resp = header.show(ui, body);
    let key = resp.header_response.id;
    resp.header_response = Row { key, background }.end(ui, resp.header_response);
    resp
}

/// Draw a selectable [`Row`] of plain labels.
fn leaf_row(
    ui: &mut egui::Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    add: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    let row = Row::begin(ui, salt);
    let rect = ui.horizontal(add).response.rect;
    let resp = ui.interact(rect, row.key, egui::Sense::click());
    row.end(ui, resp)
}

/// Lists longer than this draw only the rows on screen.
const LAZY_ROWS_FROM: usize = 200;

/// Where the tree's visible rect is kept for [`lazy_rows`].
fn viewport_id() -> egui::Id {
    egui::Id::unique("schema_tree_viewport")
}

/// Draw `count` rows of a tree list, skipping the ones outside the visible
/// part of the scroll area (as blank space of the same height), so a schema
/// with thousands of tables costs what is on screen. `row(ui, i, draw)` draws
/// row `i` when `draw`; called with `draw == false` (for a row off screen) it
/// only says whether the row is taller than one line (an open table) and so
/// must be drawn anyway. `step` is the height of a one-line row, measured
/// from the rows drawn.
fn lazy_rows(
    ui: &mut egui::Ui,
    count: usize,
    step: &mut f32,
    mut row: impl FnMut(&mut egui::Ui, usize, bool) -> bool,
) {
    // The scroll area's visible part, not this `ui`'s clip rect: while a
    // group opens, its body is clipped to the part shown so far, and rows
    // below that must still be drawn.
    let clip = ui
        .ctx()
        .data(|d| d.get_temp::<egui::Rect>(viewport_id()))
        .unwrap_or_else(|| ui.clip_rect());
    // Short lists are drawn whole: skipping saves little there, and every
    // row stays reachable (e.g. by screen readers).
    let virtual_list = count > LAZY_ROWS_FROM;
    let mut skipped = 0.0;
    let mut measured: Option<f32> = None;
    for i in 0..count {
        let y = ui.cursor().top() + skipped;
        let off_screen =
            virtual_list && *step > 0.0 && (y + *step < clip.top() || y > clip.bottom());
        if off_screen && !row(ui, i, false) {
            skipped += *step;
            continue;
        }
        if skipped > 0.0 {
            ui.add_space(skipped);
            skipped = 0.0;
        }
        let before = ui.cursor().top();
        row(ui, i, true);
        // The smallest row is a one-line row (an open or animating one is
        // taller).
        let h = ui.cursor().top() - before;
        if h > 0.0 {
            measured = Some(measured.map_or(h, |m: f32| m.min(h)));
        }
    }
    if skipped > 0.0 {
        ui.add_space(skipped);
    }
    if let Some(h) = measured {
        *step = h;
    }
}

/// Where a table node is: its connection, schema and index in the schema's
/// table list.
struct Node<'a> {
    conn: Uuid,
    engine: sqail_client::proto::Engine,
    schema: &'a str,
    index: usize,
}

/// What the tree says about a table besides its name.
fn table_tag(table: &TableInfo) -> Option<&'static str> {
    if table.kind == TableKind::MaterializedView {
        Some("materialized")
    } else if table.foreign {
        Some("foreign")
    } else if table.partitioned {
        Some("partitioned")
    } else {
        None
    }
}

fn table_node(
    ui: &mut egui::Ui,
    t: &mut TreeCtx<'_>,
    client: &Option<Client>,
    node: &Node<'_>,
    table: &TableInfo,
    open: Option<bool>,
    actions: &mut Vec<Action>,
) -> bool {
    let (conn, engine, schema) = (node.conn, node.engine, node.schema);
    let icon = if table.kind == TableKind::Table {
        "⊞"
    } else {
        "👁"
    };
    let mut title = egui::text::LayoutJob::default();
    let style = ui.style().clone();
    RichText::new(format!("{icon} {}", table.name)).append_to(
        &mut title,
        &style,
        egui::FontSelection::Default,
        egui::Align::Center,
    );
    if let Some(tag) = table_tag(table) {
        RichText::new(format!("  {tag}")).weak().small().append_to(
            &mut title,
            &style,
            egui::FontSelection::Default,
            egui::Align::Center,
        );
    }
    let plain = table.kind == TableKind::Table && !table.foreign;
    let resp = tree_header(
        ui,
        CollapsingHeader::new(title)
            .id_salt(("table", conn, schema, &table.name))
            .open(open),
        |ui| {
            let (sc, name) = (schema.to_string(), table.name.clone());
            // Partitions are listed under their parent, not with the tables.
            let partitions: Vec<(usize, TableInfo)> = {
                let children = t
                    .schema
                    .views
                    .get(&conn)
                    .and_then(|v| v.get(schema))
                    .and_then(|v| v.partitions.get(&node.index).cloned())
                    .unwrap_or_default();
                match t.schema.ready(conn, &SchemaKey::Tables(sc.clone())) {
                    Some(SchemaData::Tables(ts)) => children
                        .into_iter()
                        .filter_map(|i| ts.get(i).map(|x| (i, x.clone())))
                        .collect(),
                    _ => Vec::new(),
                }
            };
            if !partitions.is_empty() {
                tree_header(
                    ui,
                    CollapsingHeader::new(format!("Partitions ({})", partitions.len()))
                        .id_salt(("parts", conn, &sc, &name)),
                    |ui| {
                        for (index, p) in &partitions {
                            let child = Node {
                                index: *index,
                                ..*node
                            };
                            table_node(ui, t, client, &child, p, None, actions);
                        }
                    },
                );
            }
            match t.schema.get(
                client,
                t.worker,
                conn,
                SchemaKey::Columns(sc.clone(), name.clone()),
            ) {
                Some(Load::Ready(SchemaData::Columns(cols))) => {
                    for col in cols {
                        leaf_row(ui, ("column", &col.name), |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(&col.name);
                            if col.primary_key {
                                ui.label(
                                    RichText::new("PK")
                                        .small()
                                        .strong()
                                        .color(theme::accent(ui.visuals().dark_mode)),
                                );
                            }
                            let mut ty = col.data_type.clone();
                            if !col.nullable {
                                ty.push_str(" not null");
                            }
                            if col.identity.is_some() {
                                ty.push_str(if engine == sqail_client::proto::Engine::Sqlite {
                                    " rowid"
                                } else {
                                    " identity"
                                });
                            } else if col.generated.is_some() {
                                ty.push_str(" generated");
                            }
                            ui.label(RichText::new(ty).weak().small());
                        });
                    }
                }
                Some(Load::Failed(e)) => {
                    ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e.clone());
                }
                _ => {
                    ui.spinner();
                }
            }
            // Triggers, from the schema's objects (none from an older
            // service).
            let triggers: Vec<SchemaObject> =
                match t.schema.ready(conn, &SchemaKey::Objects(sc.clone())) {
                    Some(SchemaData::Objects(os)) => os
                        .iter()
                        .filter(|o| {
                            o.kind == SchemaObjectKind::Trigger
                                && o.table.as_deref() == Some(name.as_str())
                        })
                        .cloned()
                        .collect(),
                    _ => Vec::new(),
                };
            if !triggers.is_empty() {
                tree_header(
                    ui,
                    CollapsingHeader::new(format!("Triggers ({})", triggers.len()))
                        .id_salt(("triggers", conn, &sc, &name)),
                    |ui| {
                        for o in &triggers {
                            object_row(ui, engine, &sc, o, "⚡", actions);
                        }
                    },
                );
            }
            if plain {
                tree_header(
                    ui,
                    CollapsingHeader::new("Indexes").id_salt(("idx", conn, &sc, &name)),
                    |ui| match t.schema.get(
                        client,
                        t.worker,
                        conn,
                        SchemaKey::Indexes(sc.clone(), name.clone()),
                    ) {
                        Some(Load::Ready(SchemaData::Indexes(ix))) => {
                            if ix.is_empty() {
                                ui.label(RichText::new("none").weak());
                            }
                            for i in ix {
                                let kind = if i.primary {
                                    "primary"
                                } else if i.unique {
                                    "unique"
                                } else {
                                    ""
                                };
                                leaf_row(ui, ("index", &i.name), |ui| {
                                    ui.label(format!(
                                        "{} ({}) {kind}",
                                        i.name,
                                        i.columns.join(", ")
                                    ));
                                });
                            }
                        }
                        Some(Load::Failed(e)) => {
                            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e.clone());
                        }
                        _ => {
                            ui.spinner();
                        }
                    },
                );
                tree_header(
                    ui,
                    CollapsingHeader::new("Foreign keys").id_salt(("fk", conn, &sc, &name)),
                    |ui| match t.schema.get(
                        client,
                        t.worker,
                        conn,
                        SchemaKey::ForeignKeys(sc.clone(), name.clone()),
                    ) {
                        Some(Load::Ready(SchemaData::ForeignKeys(fks))) => {
                            if fks.is_empty() {
                                ui.label(RichText::new("none").weak());
                            }
                            for f in fks {
                                leaf_row(ui, ("fk", &f.name, &f.columns), |ui| {
                                    ui.label(format!(
                                        "({}) → {} ({})",
                                        f.columns.join(", "),
                                        f.ref_table,
                                        f.ref_columns.join(", ")
                                    ));
                                })
                                .on_hover_text(&f.name);
                            }
                        }
                        Some(Load::Failed(e)) => {
                            ui.colored_label(Color32::from_rgb(0xd6, 0x45, 0x45), e.clone());
                        }
                        _ => {
                            ui.spinner();
                        }
                    },
                );
            }
        },
    );
    let name = table.name.clone();
    let kind = if table.kind == TableKind::Table {
        ObjectKind::Table
    } else {
        ObjectKind::View
    };
    // The designer edits plain tables: not foreign or partitioned ones, nor
    // partitions.
    let designable = plain && !table.partitioned && table.partition_of.is_none();
    let drop_kind = match (table.kind, table.foreign) {
        (TableKind::Table, false) => DropKind::Table,
        (TableKind::Table, true) => DropKind::ForeignTable,
        (TableKind::View, _) => DropKind::View,
        (TableKind::MaterializedView, _) => DropKind::MaterializedView,
    };
    let item = DropItem {
        engine,
        schema: schema.into(),
        name: name.clone(),
        kind,
    };
    if drag_source(ui, &resp.header_response, conn, item).drag_started() {
        // A drop on a blank line lists the columns; have them ready.
        t.schema.ensure(
            client,
            t.worker,
            conn,
            SchemaKey::Columns(schema.into(), name.clone()),
        );
    }
    resp.header_response.context_menu(|ui| {
        if ui.button("SELECT top 100").clicked() {
            actions.push(Action::SelectTop {
                conn,
                schema: schema.into(),
                table: name.clone(),
            });
            ui.close();
        }
        if designable && ui.button("Design table…").clicked() {
            actions.push(Action::Design {
                conn,
                schema: schema.into(),
                table: name.clone(),
            });
            ui.close();
        }
        if plain && ui.button("Import CSV…").clicked() {
            actions.push(Action::Import {
                conn,
                schema: schema.into(),
                table: name.clone(),
            });
            ui.close();
        }
        if ui.button("Script CREATE").clicked() {
            actions.push(Action::Ddl {
                conn,
                alter: None,
                schema: schema.into(),
                name: name.clone(),
                arguments: None,
            });
            ui.close();
        }
        ui.separator();
        if ui
            .button(
                RichText::new(format!("Drop {}…", drop_kind.noun()))
                    .color(Color32::from_rgb(0xd6, 0x45, 0x45)),
            )
            .clicked()
        {
            actions.push(Action::DropTable {
                conn,
                engine,
                schema: schema.into(),
                table: name.clone(),
                kind: drop_kind.clone(),
            });
            ui.close();
        }
        ui.separator();
        if ui.button("Copy name").clicked() {
            let qualified = format!(
                "{}.{}",
                sql::quote_ident(engine, schema),
                sql::quote_ident(engine, &name)
            );
            actions.push(Action::Copy(qualified));
            ui.close();
        }
        if ui
            .button("Refresh")
            .on_hover_text("Reload its columns, indexes and foreign keys")
            .clicked()
        {
            actions.push(Action::RefreshTable {
                conn,
                schema: schema.into(),
                table: name.clone(),
            });
            ui.close();
        }
    });
    if resp.header_response.double_clicked() {
        actions.push(Action::SelectTop {
            conn,
            schema: schema.into(),
            table: name,
        });
    }
    resp.openness > 0.0
}

/// Make a tree row draggable into the editor. Re-registers the row's own id,
/// so it keeps its click behaviour and gains drag.
fn drag_source(
    ui: &egui::Ui,
    row: &egui::Response,
    connection: Uuid,
    item: DropItem,
) -> egui::Response {
    let drag = ui.interact(row.rect, row.id, egui::Sense::click_and_drag());
    if drag.dragged()
        && let Some(pos) = ui.ctx().pointer_latest_pos()
    {
        egui::Area::new(egui::Id::unique("sql_drag_label"))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .fixed_pos(pos + egui::vec2(14.0, 10.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label(RichText::new(item.qualified()).monospace());
                });
            });
    }
    drag.dnd_set_drag_payload(SqlDrop { connection, item });
    drag
}

fn apply(app: &mut SqailApp, a: Action, ctx: &egui::Context) {
    match a {
        Action::NewTab(conn) => {
            app.new_tab(Some(conn));
        }
        Action::Edit(id) => {
            if let Some(c) = app.service.connection(id) {
                app.dialog = Dialog::Connection(Box::new(ConnForm::edit(c)));
            }
        }
        Action::NewConnection(folder) => {
            app.dialog = Dialog::Connection(Box::new(ConnForm::in_folder(folder)));
        }
        Action::NewFolder => crate::folders::new_folder(app),
        Action::DeleteFolder(name) => crate::folders::delete_folder(app, &name),
        Action::StartRename(target, current) => {
            app.schema.rename = Some(Rename::new(target, &current));
        }
        Action::CommitRename => crate::folders::commit_rename(app),
        Action::CancelRename => app.schema.rename = None,
        Action::Move { conn, folder } => crate::folders::move_connection(app, conn, folder),
        Action::Duplicate(id) => {
            if let Some(c) = app.service.connection(id) {
                let taken: Vec<&str> = app
                    .service
                    .connections
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect();
                app.dialog = Dialog::Connection(Box::new(ConnForm::duplicate(c, &taken)));
            }
        }
        Action::DiscoverAzure(id) => {
            let (Some(client), Some(c)) = (app.service.client.clone(), app.service.connection(id))
            else {
                return;
            };
            app.dialog = Dialog::AzureDiscover(Box::new(DiscoverForm::new(c)));
            app.worker.run(async move {
                Msg::AzureDiscovered {
                    source: id,
                    result: client.azure_discover(id).await.map_err(|e| e.to_string()),
                }
            });
        }
        Action::Delete(id, name) => app.dialog = Dialog::ConfirmDelete(id, name),
        Action::Test(id) => {
            let Some(client) = app.service.client.clone() else {
                return;
            };
            let name = app
                .service
                .connection(id)
                .map(|c| c.name.clone())
                .unwrap_or_default();
            app.worker.run(async move {
                match client.test_connection(id).await {
                    Ok(r) if r.ok => Msg::Notice {
                        text: format!("{name}: OK in {} ms", r.latency_ms),
                        error: false,
                    },
                    Ok(r) => Msg::Notice {
                        text: format!("{name}: {}", r.error.unwrap_or_default()),
                        error: true,
                    },
                    Err(e) => Msg::Notice {
                        text: format!("{name}: {e}"),
                        error: true,
                    },
                }
            });
        }
        Action::Refresh(id) => app.schema.invalidate(id),
        Action::RefreshSchema { conn, schema } => app.schema.invalidate_schema(conn, &schema),
        Action::RefreshTable {
            conn,
            schema,
            table,
        } => app.schema.invalidate_table_details(conn, &schema, &table),
        Action::SelectTop {
            conn,
            schema,
            table,
        } => {
            let Some(engine) = app.engine_of(Some(conn)) else {
                return;
            };
            let text = sql::select_top(engine, Some(&schema), &table, 100);
            let idx = app.open_text_tab(conn, table, text.clone());
            app.run_sql(idx, text);
        }
        Action::Ddl {
            conn,
            alter,
            schema,
            name,
            arguments,
        } => {
            let Some(client) = app.service.client.clone() else {
                return;
            };
            app.worker.run(async move {
                let ddl = match &arguments {
                    Some(a) => client.routine_ddl(conn, Some(&schema), &name, a).await,
                    None => client.ddl(conn, Some(&schema), &name).await,
                };
                match ddl {
                    Ok(d) => Msg::OpenInTab {
                        connection: conn,
                        title: format!("{name}.sql"),
                        text: match alter {
                            Some(e) => sql::alter::alter_routine(e, &d.ddl, &schema, &name),
                            None => d.ddl,
                        },
                        run: false,
                    },
                    // The service says why (e.g. which GRANT is missing): put
                    // that in a tab, where it can be read and copied, instead
                    // of a status-bar notice that fades after a few seconds.
                    Err(e @ sqail_client::Error::Api { .. }) => Msg::OpenInTab {
                        connection: conn,
                        title: format!("{name}.sql"),
                        text: ddl_error_text(&schema, &name, &e.to_string()),
                        run: false,
                    },
                    Err(e) => Msg::Notice {
                        text: format!("Script {name}: {e}"),
                        error: true,
                    },
                }
            });
        }
        Action::Copy(text) => ctx.copy_text(text),
        Action::Design {
            conn,
            schema,
            table,
        } => crate::designer::open(app, conn, Some(schema), Some(table)),
        Action::NewTable { conn, schema } => crate::designer::open(app, conn, schema, None),
        Action::DropTable {
            conn,
            engine,
            schema,
            table,
            kind,
        } => {
            app.dialog = Dialog::DropTable(Box::new(crate::dialogs::DropTable::object(
                conn, engine, schema, table, kind,
            )));
        }
        Action::Import {
            conn,
            schema,
            table,
        } => {
            app.worker.run(async move {
                let file = rfd::AsyncFileDialog::new()
                    .add_filter("CSV", &["csv", "tsv", "txt"])
                    .pick_file()
                    .await;
                match file {
                    Some(f) => Msg::ImportPicked {
                        conn,
                        schema,
                        table,
                        path: f.path().to_path_buf(),
                    },
                    None => Msg::Notice {
                        text: String::new(),
                        error: false,
                    },
                }
            });
        }
    }
}

/// A run in tab `tab_id` finished: if its SQL may have changed the schema
/// (see [`sql::ddl::changes_schema`]), reload its connection's tree. Inside
/// a transaction that waits for the transaction to end: the tree is read on
/// other connections, which don't see uncommitted DDL (and on SQL Server
/// would block on it). A failed script is counted too: statements before
/// the error may have run, and a needless reload is cheap.
pub fn after_run(app: &mut SqailApp, tab_id: u64) {
    let Some(tab) = app.tabs.iter().find(|t| t.id == tab_id) else {
        return;
    };
    let (Some(conn), Some(run)) = (tab.connection, tab.run.as_ref()) else {
        return;
    };
    let in_transaction = tab.in_transaction;
    if app
        .engine_of(Some(conn))
        .is_some_and(|e| sql::ddl::changes_schema(&run.sql, e))
    {
        app.schema.ddl_pending.insert(tab_id, conn);
    }
    if !in_transaction && let Some(conn) = app.schema.ddl_pending.remove(&tab_id) {
        app.schema.invalidate(conn);
    }
}

/// The schema cache seen through the completer's [`Catalog`](crate::sql::complete::Catalog) trait. Lookups
/// that miss are recorded so the app can load them.
pub struct TreeCatalog<'a> {
    tree: &'a SchemaTree,
    conn: Uuid,
    pub missing: std::cell::RefCell<Vec<SchemaKey>>,
}

impl<'a> TreeCatalog<'a> {
    pub fn new(tree: &'a SchemaTree, conn: Uuid) -> Self {
        Self {
            tree,
            conn,
            missing: Default::default(),
        }
    }

    fn lookup(&self, key: SchemaKey) -> Option<&'a SchemaData> {
        let found = self.tree.ready(self.conn, &key);
        if found.is_none() {
            self.missing.borrow_mut().push(key);
        }
        found
    }

    /// Canonical spelling of a schema name (identifiers are case-insensitive
    /// unless quoted; the catalog has the real spelling).
    fn schema_name(&self, schema: &str) -> String {
        match self.tree.ready(self.conn, &SchemaKey::Schemas) {
            Some(SchemaData::Schemas(list)) => list
                .iter()
                .find(|s| s.name.eq_ignore_ascii_case(schema))
                .map(|s| s.name.clone())
                .unwrap_or_else(|| schema.to_string()),
            _ => schema.to_string(),
        }
    }

    fn table_name(&self, schema: &str, table: &str) -> String {
        match self
            .tree
            .ready(self.conn, &SchemaKey::Tables(schema.to_string()))
        {
            Some(SchemaData::Tables(list)) => list
                .iter()
                .find(|t| t.name.eq_ignore_ascii_case(table))
                .map(|t| t.name.clone())
                .unwrap_or_else(|| table.to_string()),
            _ => table.to_string(),
        }
    }
}

impl sql::complete::Catalog for TreeCatalog<'_> {
    fn schemas(&self) -> Option<Vec<String>> {
        match self.lookup(SchemaKey::Schemas)? {
            SchemaData::Schemas(s) => Some(s.iter().map(|n| n.name.clone()).collect()),
            _ => None,
        }
    }

    fn tables(&self, schema: &str) -> Option<Vec<TableInfo>> {
        match self.lookup(SchemaKey::Tables(self.schema_name(schema)))? {
            SchemaData::Tables(t) => Some(t.clone()),
            _ => None,
        }
    }

    fn columns(&self, schema: &str, table: &str) -> Option<Vec<ColumnInfo>> {
        let schema = self.schema_name(schema);
        let table = self.table_name(&schema, table);
        match self.lookup(SchemaKey::Columns(schema, table))? {
            SchemaData::Columns(c) => Some(c.clone()),
            _ => None,
        }
    }

    fn foreign_keys(&self, schema: &str, table: &str) -> Option<Vec<ForeignKeyInfo>> {
        let schema = self.schema_name(schema);
        let table = self.table_name(&schema, table);
        match self.lookup(SchemaKey::ForeignKeys(schema, table))? {
            SchemaData::ForeignKeys(f) => Some(f.clone()),
            _ => None,
        }
    }
}

/// What a "Script definition" tab shows when the service could not script the
/// object: its explanation as SQL comments, so a GRANT it suggests can be
/// copied (or uncommented) as is.
fn ddl_error_text(schema: &str, name: &str, error: &str) -> String {
    let mut text = format!("-- Could not script {schema}.{name}:\n");
    for line in error.lines() {
        text.push_str("-- ");
        text.push_str(line);
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod ddl_error_tests {
    #[test]
    fn every_line_is_a_comment() {
        let t = super::ddl_error_text(
            "dbo",
            "p",
            "no rights.\nGRANT VIEW DEFINITION ON SCHEMA::[dbo] TO [u];",
        );
        assert_eq!(
            t,
            "-- Could not script dbo.p:\n-- no rights.\n-- GRANT VIEW DEFINITION ON SCHEMA::[dbo] TO [u];\n"
        );
    }
}
