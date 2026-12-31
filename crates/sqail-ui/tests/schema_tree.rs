//! The sidebar's schema tree on a large synthetic catalog (egui_kittest): the
//! filter reveals matches, and drawing stays cheap with thousands of tables.
//! The catalog is put straight into the tree's cache, so no database is
//! needed; the in-process service only answers (and fails) stray requests.

use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use sqail_client::proto::QueryRequest;
use sqail_client::proto::{
    ColumnInfo, Connection, ConnectionInput, ConnectionParams, NamedItem, RoutineInfo, RoutineKind,
    SchemaObject, SchemaObjectKind, SqliteParams, TableInfo, TableKind,
};
use sqail_client::{Client, On, Target, Trust};
use sqail_ui::SqailApp;
use sqail_ui::app::ServiceStatus;
use sqail_ui::schema::{SchemaData, SchemaKey, SchemaMsg};
use sqail_ui::settings::{ServiceProfile, Settings};

struct Env {
    rt: tokio::runtime::Runtime,
    _dir: tempfile::TempDir,
    _server: sqail_service::Server,
    /// A client of the service, to change the database behind the UI's back.
    client: Client,
    /// The SQLite connection "small db".
    small: uuid::Uuid,
}

impl Env {
    fn exec(&self, sql: &str) {
        self.rt
            .block_on(
                self.client
                    .query_all(On::Connection(self.small), &QueryRequest::new(sql)),
            )
            .unwrap();
    }
}

fn env() -> Env {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = sqail_service::Config {
        data_dir: dir.path().join("service"),
        bind: "127.0.0.1:0".parse().unwrap(),
        docs_ui: false,
        ..Default::default()
    };
    cfg.sqlite.allowed_dirs = vec![dir.path().to_path_buf()];
    std::fs::create_dir_all(&cfg.data_dir).unwrap();
    let server = rt.block_on(sqail_service::start(cfg)).unwrap();
    let url = format!("https://{}", server.addr);
    let token = server.bootstrap_token.clone().unwrap();
    let client = Client::new(&Target {
        url: url.clone(),
        token: token.clone(),
        trust: Trust::Pinned(server.fingerprint.clone()),
        identity: None,
    })
    .unwrap();
    let small = rt.block_on(async {
        client
            .create_connection(&ConnectionInput {
                name: "small db".into(),
                params: ConnectionParams::Sqlite(SqliteParams {
                    path: dir.path().join("small.db").to_string_lossy().into(),
                    create: true,
                }),
                password: None,
                ssl_client_key: None,
                read_only: false,
                confirm_writes: None,
                color: None,
                environment: None,
                folder: None,
            })
            .await
            .unwrap()
            .id
    });
    sqail_ui::settings::override_config_dir(dir.path().join("ui"));
    sqail_ui::secrets::force_file_store();
    let mut settings = Settings::default();
    settings.upsert_service(ServiceProfile {
        name: "test".into(),
        url: url.clone(),
        fingerprint: Some(server.fingerprint.clone()),
        local: false,
        client_cert: None,
        client_key: None,
    });
    settings.save();
    sqail_ui::secrets::save_token(&url, &token).unwrap();
    Env {
        rt,
        _dir: dir,
        _server: server,
        client,
        small,
    }
}

fn app() -> Harness<'static, SqailApp> {
    let mut h = Harness::builder()
        .with_size([1280.0, 800.0])
        .build_eframe(|cc| SqailApp::new(cc));
    let start = Instant::now();
    while !(h.state().service.status == ServiceStatus::Connected
        && !h.state().service.connections.is_empty())
    {
        assert!(start.elapsed() < Duration::from_secs(20), "service");
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
    h.run_steps(3);
    h
}

const BIG: &str = "00000000-0000-0000-0000-0000000000b1";

/// A PostgreSQL profile the service does not know: everything the tree shows
/// for it comes from the cache this test fills.
fn big_connection() -> Connection {
    serde_json::from_value(serde_json::json!({
        "id": BIG, "name": "big", "engine": "postgres",
        "params": {"engine": "postgres", "host": "db", "database": "big", "user": "u"},
        "has_password": true, "read_only": false, "color": null, "environment": null,
        "folder": null, "created_at": "2026-01-01T00:00:00Z", "updated_at": "2026-01-01T00:00:00Z"
    }))
    .unwrap()
}

fn put(h: &mut Harness<'_, SqailApp>, key: SchemaKey, data: SchemaData) {
    h.state_mut().schema.apply(SchemaMsg {
        connection: BIG.parse().unwrap(),
        key,
        result: Ok(data),
    });
}

/// Schema `big` with `n` tables `t_00000`…, plus `few` schemas `s1`… with
/// ten tables and one function each.
fn catalog(h: &mut Harness<'_, SqailApp>, n: usize, few: usize) {
    h.state_mut().service.connections.push(big_connection());
    let mut schemas = vec![NamedItem { name: "big".into() }];
    schemas.extend((1..=few).map(|i| NamedItem {
        name: format!("s{i}"),
    }));
    put(h, SchemaKey::Schemas, SchemaData::Schemas(schemas));
    let table = |s: &str, name: String| TableInfo {
        schema: Some(s.into()),
        name,
        kind: TableKind::Table,
        foreign: false,
        partitioned: false,
        partition_of: None,
    };
    put(
        h,
        SchemaKey::Tables("big".into()),
        SchemaData::Tables((0..n).map(|i| table("big", format!("t_{i:05}"))).collect()),
    );
    put(
        h,
        SchemaKey::Routines("big".into()),
        SchemaData::Routines(vec![]),
    );
    for i in 1..=few {
        let s = format!("s{i}");
        put(
            h,
            SchemaKey::Tables(s.clone()),
            SchemaData::Tables(
                (0..10)
                    .map(|j| table(&s, format!("{s}_table_{j}")))
                    .collect(),
            ),
        );
        put(
            h,
            SchemaKey::Routines(s.clone()),
            SchemaData::Routines(vec![RoutineInfo {
                schema: Some(s.clone()),
                name: format!("{s}_fn"),
                kind: RoutineKind::Function,
                table_valued: i == 3,
                arguments: None,
            }]),
        );
    }
}

/// Median wall time of `frames` frames.
fn frame_time(h: &mut Harness<'_, SqailApp>, frames: usize) -> Duration {
    let mut times: Vec<Duration> = (0..frames)
        .map(|_| {
            let t = Instant::now();
            h.step();
            t.elapsed()
        })
        .collect();
    times.sort();
    times[frames / 2]
}

/// 5 000 tables in one schema: frame times with the schema open, unfiltered
/// and filtered. Printed (run with `--nocapture`) and bounded loosely, so a
/// slow CI machine does not fail it but drawing every row every frame does.
#[test]
fn large_catalog_frame_time() {
    let _e = env();
    let mut h = app();
    catalog(&mut h, 5000, 0);
    h.run_steps(2);
    let base = frame_time(&mut h, 30);
    h.run_steps(2);
    h.get_by_label("big").click();
    h.run_steps(4);
    // A single schema: its tables are listed right under the connection.
    h.get_by_label("Tables (5000)");
    let open = frame_time(&mut h, 30);
    h.state_mut().schema.filter = "t_04".into();
    h.run_steps(4);
    h.get_by_label("Tables (1000)");
    let filtered = frame_time(&mut h, 30);
    eprintln!(
        "schema tree, 5000 tables: closed {base:?}, open {open:?}, filtered (1000 rows) {filtered:?}"
    );
    // Before rows off screen were skipped, an open 5 000-table schema took
    // ~400 ms a frame in a debug build; now it is about the closed tree's.
    assert!(
        open < base * 4 + Duration::from_millis(30),
        "an open 5000-table schema costs {open:?} a frame (closed: {base:?})"
    );
    assert!(
        filtered < base * 4 + Duration::from_millis(30),
        "a filtered 5000-table schema costs {filtered:?} a frame (closed: {base:?})"
    );

    // Scrolled to the end, the last table is drawn where it belongs.
    h.state_mut().schema.filter.clear();
    h.run_steps(4);
    h.get_by_label("big").hover();
    h.run_steps(2);
    for _ in 0..40 {
        h.event(egui::Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            unit: egui::MouseWheelUnit::Page,
            delta: egui::vec2(0.0, -100.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
        });
        h.step();
    }
    h.run_steps(4);
    let last = h.get_by_label("⊞ t_04999");
    let before = h.get_by_label("⊞ t_04998");
    let (a, b) = (before.rect(), last.rect());
    assert!(
        (b.top() - a.bottom()).abs() < 8.0,
        "rows stay in order: {a:?} then {b:?}"
    );
}

/// The filter opens every node with a match (also one closed earlier), hides
/// schemas without one, and matches loaded columns.
#[test]
fn filter_reveals_matches() {
    let _e = env();
    let mut h = app();
    catalog(&mut h, 20, 3);
    put(
        &mut h,
        SchemaKey::Columns("s2".into(), "s2_table_5".into()),
        SchemaData::Columns(vec![ColumnInfo {
            name: "needle_col".into(),
            ordinal: 1,
            data_type: "int".into(),
            nullable: true,
            default: None,
            primary_key: false,
            identity: None,
            generated: None,
            comment: None,
        }]),
    );
    h.run_steps(2);
    h.get_by_label("big").click();
    h.run_steps(4);
    // Open s1 and close it again: the filter must still open it.
    h.get_by_label("s1").click();
    h.run_steps(4);
    h.get_by_label("Tables (10)");
    h.get_by_label("s1").click();
    h.run_steps(4);
    assert!(h.query_by_label("⊞ s1_table_3").is_none());

    h.state_mut().schema.filter = "S1_TABLE_3".into();
    h.run_steps(6);
    h.get_by_label("⊞ s1_table_3");
    assert!(h.query_by_label("s2").is_none(), "s2 has no match");
    assert!(h.query_by_label("s3").is_none(), "s3 has no match");
    assert!(h.query_by_label("big").is_some());

    // A routine matches too.
    h.state_mut().schema.filter = "s3_fn".into();
    h.run_steps(6);
    h.get_by_label("ƒ s3_fn");
    // A table-valued function says so.
    h.get_by_label("table");
    assert!(h.query_by_label("s1").is_none());

    // A loaded column matches: its table is listed and opened.
    h.state_mut().schema.filter = "needle".into();
    h.run_steps(6);
    h.get_by_label("⊞ s2_table_5");
    h.get_by_label("needle_col");
    assert!(h.query_by_label("⊞ s2_table_4").is_none());

    // No filter: everything is back.
    h.state_mut().schema.filter.clear();
    h.run_steps(6);
    h.get_by_label("s1");
    h.get_by_label("s3");
}

/// Typing a filter loads every schema's tables in one request, not one
/// request per schema.
#[test]
fn filter_loads_tables_in_one_request() {
    let _e = env();
    let mut h = app();
    h.state_mut().service.connections.push(big_connection());
    let schemas = (0..50)
        .map(|i| NamedItem {
            name: format!("s{i}"),
        })
        .collect();
    put(&mut h, SchemaKey::Schemas, SchemaData::Schemas(schemas));
    h.run_steps(2);
    h.get_by_label("big").click();
    h.run_steps(4);
    h.state_mut().schema.filter = "orders".into();
    h.run_steps(10);
    let keys = h.state().schema.cached_keys(BIG.parse().unwrap());
    assert!(keys.contains(&SchemaKey::AllTables), "{keys:?}");
    assert!(keys.contains(&SchemaKey::AllRoutines), "{keys:?}");
    let per_schema = keys
        .iter()
        .filter(|k| matches!(k, SchemaKey::Tables(_) | SchemaKey::Routines(_)))
        .count();
    assert_eq!(per_schema, 0, "no request per schema: {keys:?}");

    // The batch's answer is filed per schema; schemas without a match hide.
    let table = |s: &str, n: &str| TableInfo {
        schema: Some(s.into()),
        name: n.into(),
        kind: TableKind::Table,
        foreign: false,
        partitioned: false,
        partition_of: None,
    };
    put(
        &mut h,
        SchemaKey::AllTables,
        SchemaData::Tables(vec![table("s7", "orders"), table("s9", "customers")]),
    );
    put(&mut h, SchemaKey::AllRoutines, SchemaData::Routines(vec![]));
    h.run_steps(6);
    h.get_by_label("⊞ orders");
    assert!(h.query_by_label("s9").is_none());
    assert!(h.query_by_label("s0").is_none());
}

/// Step until `label` is shown.
fn wait_label(h: &mut Harness<'_, SqailApp>, label: &str) {
    let start = Instant::now();
    while h.query_by_label(label).is_none() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out waiting for {label}"
        );
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
}

/// Run `sql` in tab `idx` and wait for it to finish.
fn run(h: &mut Harness<'_, SqailApp>, idx: usize, sql: &str) {
    h.state_mut().run_sql(idx, sql.into());
    let start = Instant::now();
    while h.state().tabs[idx].run.as_ref().is_none_or(|r| r.running) {
        assert!(start.elapsed() < Duration::from_secs(20), "run {sql}");
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
    h.run_steps(3);
}

fn right_click(h: &mut Harness<'_, SqailApp>, label: &str) {
    h.get_by_label(label).click_secondary();
    h.run_steps(3);
}

/// DDL run in a query tab reloads the tree (in a transaction: once it ends);
/// other SQL leaves the cache alone.
#[test]
fn ddl_in_the_editor_refreshes_the_tree() {
    let e = env();
    e.exec("CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT)");
    let mut h = app();
    // `DROP TABLE` would ask first.
    h.state_mut().settings.confirm_statements = false;
    h.get_by_label("small db").click();
    wait_label(&mut h, "⊞ people");
    let idx = h.state_mut().new_tab(Some(e.small));
    h.run_steps(2);

    run(&mut h, idx, "SELECT * FROM people");
    assert!(
        h.state()
            .schema
            .cached_keys(e.small)
            .contains(&SchemaKey::Tables("main".into())),
        "a SELECT keeps the cache"
    );

    run(&mut h, idx, "CREATE TABLE pets (id INTEGER PRIMARY KEY)");
    wait_label(&mut h, "⊞ pets");

    // Manual commit: reloaded when the transaction ends.
    h.state_mut().tabs[idx].autocommit = false;
    run(&mut h, idx, "DROP TABLE pets");
    assert!(h.state().tabs[idx].in_transaction);
    h.run_steps(4);
    assert!(
        h.query_by_label("⊞ pets").is_some(),
        "not reloaded inside the transaction"
    );
    run(&mut h, idx, "COMMIT");
    assert!(!h.state().tabs[idx].in_transaction);
    let start = Instant::now();
    while h.query_by_label("⊞ pets").is_some() {
        assert!(start.elapsed() < Duration::from_secs(20), "pets dropped");
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
    wait_label(&mut h, "⊞ people");
}

/// "Refresh" on a schema group and on a table reloads just that part.
#[test]
fn refresh_a_schema_or_a_table() {
    let e = env();
    e.exec("CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT)");
    let mut h = app();
    h.get_by_label("small db").click();
    wait_label(&mut h, "⊞ people");
    h.get_by_label("⊞ people").click();
    wait_label(&mut h, "name");

    // Changed behind the UI's back: the cached tree doesn't know yet.
    e.exec("CREATE TABLE pets (id INTEGER PRIMARY KEY); ALTER TABLE people ADD COLUMN born TEXT");
    h.run_steps(4);
    assert!(h.query_by_label("⊞ pets").is_none());
    assert!(h.query_by_label("born").is_none());

    right_click(&mut h, "⊞ people");
    h.get_by_label("Refresh").click();
    wait_label(&mut h, "born");
    assert!(
        h.query_by_label("⊞ pets").is_none(),
        "a table's refresh keeps the table list"
    );

    right_click(&mut h, "Tables (1)");
    h.get_by_label("Refresh").click();
    wait_label(&mut h, "⊞ pets");
    h.get_by_label("Tables (2)");
}

/// Partitions sit under their parent, foreign tables and materialized views
/// are marked and can't be designed, overloads show their arguments, and
/// sequences, types and triggers are listed.
#[test]
fn coverage_of_a_postgres_catalog() {
    let _e = env();
    let mut h = app();
    h.state_mut().service.connections.push(big_connection());
    put(
        &mut h,
        SchemaKey::Schemas,
        SchemaData::Schemas(vec![NamedItem { name: "app".into() }]),
    );
    let table = |n: &str, kind: TableKind| TableInfo {
        schema: Some("app".into()),
        name: n.into(),
        kind,
        foreign: false,
        partitioned: false,
        partition_of: None,
    };
    put(
        &mut h,
        SchemaKey::Tables("app".into()),
        SchemaData::Tables(vec![
            TableInfo {
                partitioned: true,
                ..table("events", TableKind::Table)
            },
            TableInfo {
                partition_of: Some("events".into()),
                ..table("events_2025", TableKind::Table)
            },
            TableInfo {
                foreign: true,
                ..table("ft", TableKind::Table)
            },
            table("mv", TableKind::MaterializedView),
            table("t", TableKind::Table),
        ]),
    );
    let f = |args: &str| RoutineInfo {
        schema: Some("app".into()),
        name: "f".into(),
        kind: RoutineKind::Function,
        table_valued: false,
        arguments: Some(args.into()),
    };
    put(
        &mut h,
        SchemaKey::Routines("app".into()),
        SchemaData::Routines(vec![f("a integer"), f("a text")]),
    );
    let object =
        |n: &str, kind: SchemaObjectKind, table: Option<&str>, detail: Option<&str>| SchemaObject {
            schema: Some("app".into()),
            name: n.into(),
            kind,
            table: table.map(String::from),
            detail: detail.map(String::from),
        };
    put(
        &mut h,
        SchemaKey::Objects("app".into()),
        SchemaData::Objects(vec![
            object("seq", SchemaObjectKind::Sequence, None, Some("bigint")),
            object("t_ins", SchemaObjectKind::Trigger, Some("t"), None),
            object("mood", SchemaObjectKind::Type, None, Some("enum")),
        ]),
    );
    h.run_steps(2);
    h.get_by_label("big").click();
    h.run_steps(4);

    // The partition is not one of the tables.
    h.get_by_label("Tables (3)");
    assert!(h.query_by_label("⊞ events_2025").is_none());
    h.get_by_label("⊞ events  partitioned").click();
    h.run_steps(4);
    h.get_by_label("Partitions (1)").click();
    h.run_steps(4);
    h.get_by_label("⊞ events_2025");
    h.get_by_label("Views (1)").click();
    h.run_steps(4);
    h.get_by_label("👁 mv  materialized");

    // Overloads, sequences, types.
    h.get_by_label("Stored Procs").click();
    h.run_steps(4);
    h.get_by_label("ƒ f(a integer)");
    h.get_by_label("ƒ f(a text)");

    // Dropping one overload names its arguments.
    right_click(&mut h, "ƒ f(a text)");
    h.get_by_label("Drop function…").click();
    h.run_steps(3);
    match &h.state().dialog {
        sqail_ui::dialogs::Dialog::DropTable(d) => {
            assert_eq!(d.sql(), "DROP FUNCTION app.f(a text)");
        }
        _ => panic!("no drop dialog"),
    }
    h.get_by_label("Drop function f?");
    h.get_by_label("Cancel").click();
    h.run_steps(3);
    h.get_by_label("Sequences (1)").click();
    h.run_steps(4);
    h.get_by_label("Types (1)").click();
    h.run_steps(4);
    h.get_by_label("# seq");
    h.get_by_label("τ mood");

    // A trigger under its table.
    h.get_by_label("⊞ t").click();
    h.run_steps(4);
    h.get_by_label("Triggers (1)").click();
    h.run_steps(4);
    h.get_by_label("⚡ t_ins");

    // Menus: no designer for a foreign or partitioned table; Drop says what.
    right_click(&mut h, "⊞ ft  foreign");
    assert!(h.query_by_label("Design table…").is_none());
    h.get_by_label("Drop foreign table…");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    right_click(&mut h, "⊞ events  partitioned");
    assert!(h.query_by_label("Design table…").is_none());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    right_click(&mut h, "⊞ t");
    h.get_by_label("Design table…");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
}

/// SQLite: a trigger is listed under its table; a view is dropped after the
/// same confirmation a table gets.
#[test]
fn sqlite_triggers_and_dropping_a_view() {
    let e = env();
    e.exec(
        "CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT);
         CREATE TRIGGER people_ins AFTER INSERT ON people BEGIN SELECT 1; END;
         CREATE VIEW names AS SELECT name FROM people;",
    );
    let mut h = app();
    h.get_by_label("small db").click();
    wait_label(&mut h, "⊞ people");
    h.get_by_label("⊞ people").click();
    wait_label(&mut h, "Triggers (1)");
    h.run_steps(4);
    h.get_by_label("Triggers (1)").click();
    wait_label(&mut h, "⚡ people_ins");

    h.get_by_label("Views (1)").click();
    wait_label(&mut h, "👁 names");
    right_click(&mut h, "👁 names");
    h.get_by_label("Drop view…").click();
    h.run_steps(3);
    h.get_by_label("Drop view names?");
    h.get_by_label("Drop").click();
    let start = Instant::now();
    while h.query_by_label("👁 names").is_some() {
        assert!(start.elapsed() < Duration::from_secs(20), "view dropped");
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
    assert!(matches!(h.state().dialog, sqail_ui::dialogs::Dialog::None));
}

/// Clicking a row selects it, and only it: headers, routines and columns.
/// The status bar shows the version.
#[test]
fn clicked_row_is_selected() {
    let _e = env();
    let mut h = app();
    catalog(&mut h, 20, 3);
    put(
        &mut h,
        SchemaKey::Columns("s2".into(), "s2_table_5".into()),
        SchemaData::Columns(vec![ColumnInfo {
            name: "a_col".into(),
            ordinal: 1,
            data_type: "int".into(),
            nullable: true,
            default: None,
            primary_key: false,
            identity: None,
            generated: None,
            comment: None,
        }]),
    );
    h.run_steps(2);
    h.get_by_label(concat!("sqail ", env!("CARGO_PKG_VERSION")));

    let selected = |h: &Harness<'_, SqailApp>, label: &str| {
        h.get_by_label(label)
            .accesskit_node()
            .is_selected()
            .unwrap_or(false)
    };
    let click = |h: &mut Harness<'_, SqailApp>, label: &str| {
        h.get_by_label(label).click();
        h.run_steps(6);
    };
    click(&mut h, "big");
    click(&mut h, "s1");
    assert!(selected(&h, "s1"));
    // Closed again, so the rows below are on screen.
    click(&mut h, "s1");
    click(&mut h, "s2");
    assert!(selected(&h, "s2") && !selected(&h, "s1"));
    click(&mut h, "⊞ s2_table_5");
    assert!(selected(&h, "⊞ s2_table_5") && !selected(&h, "s2"));
    // A right-click selects too, so it is clear what the menu is for.
    h.get_by_label("⊞ s2_table_4").click_secondary();
    h.run_steps(6);
    assert!(selected(&h, "⊞ s2_table_4") && !selected(&h, "⊞ s2_table_5"));
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    // A column (a plain label below its table) takes the selection over.
    let at = h.get_by_label("a_col").rect().center();
    h.hover_at(at);
    h.drag_at(at);
    h.drop_at(at);
    h.run_steps(4);
    assert!(!selected(&h, "⊞ s2_table_4"));
}

/// A click beside a row's text, at either end of the tree, is a click on it.
#[test]
fn rows_are_clickable_over_the_full_width() {
    let _e = env();
    let mut h = app();
    catalog(&mut h, 20, 3);
    h.run_steps(2);
    let click = |h: &mut Harness<'_, SqailApp>, label: &str, x: f32, button| {
        let at = egui::pos2(x, h.get_by_label(label).rect().center().y);
        h.hover_at(at);
        h.step();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: at,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        }
        h.run_steps(6);
    };
    let selected = |h: &Harness<'_, SqailApp>, label: &str| {
        h.get_by_label(label)
            .accesskit_node()
            .is_selected()
            .unwrap_or(false)
    };
    // The tree is 280 wide.
    let (left, right) = (h.get_by_label("+ Query").rect().left() + 1.0, 250.0);
    use egui::PointerButton::{Primary, Secondary};

    // Headers open and are selected.
    click(&mut h, "big", right, Primary);
    click(&mut h, "s2", left, Primary);
    assert!(selected(&h, "s2"));
    click(&mut h, "Stored Procs", right, Primary);
    assert!(selected(&h, "Stored Procs"));
    // Rows without children, and their menu.
    click(&mut h, "ƒ s2_fn", right, Primary);
    assert!(selected(&h, "ƒ s2_fn"));
    click(&mut h, "⊞ s2_table_4", right, Secondary);
    assert!(selected(&h, "⊞ s2_table_4"));
    h.get_by_label("SELECT top 100");
}

/// *+ Query* opens a tab on the selected row's connection. Ctrl+N does too,
/// until a tab is used again: then it is that tab's connection.
#[test]
fn new_query_uses_the_selected_connection() {
    let e = env();
    let mut h = app();
    catalog(&mut h, 20, 0);
    h.state_mut().tabs[0].connection = Some(e.small);
    h.run_steps(2);
    let big = Some(BIG.parse().unwrap());
    let active = |h: &Harness<'_, SqailApp>| {
        let app = h.state();
        (app.tabs.len(), app.tabs[app.active].connection)
    };
    let ctrl_n = |h: &mut Harness<'_, SqailApp>| {
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::N);
        h.run_steps(4);
    };

    // Nothing selected: the active tab's connection.
    h.get_by_label("+ Query").click();
    h.run_steps(4);
    assert_eq!(active(&h), (2, Some(e.small)));

    h.get_by_label("big").click();
    h.run_steps(4);
    ctrl_n(&mut h);
    assert_eq!(active(&h), (3, big));

    // Back in a tab on the other connection.
    h.state_mut().active = 0;
    h.run_steps(2);
    ctrl_n(&mut h);
    assert_eq!(active(&h), (4, Some(e.small)));
    // The button is next to the selected row, and goes by that.
    h.get_by_label("+ Query").click();
    h.run_steps(4);
    assert_eq!(active(&h), (5, big));
}

/// Dropping a table on the tab bar opens its SELECT in a new tab, on the
/// table's connection, and leaves the tab that was open alone. Letting go
/// elsewhere opens nothing.
#[test]
fn table_dropped_on_the_tab_bar_opens_a_select() {
    let e = env();
    let mut h = app();
    catalog(&mut h, 20, 0);
    let column = |name: &str, ordinal| ColumnInfo {
        name: name.into(),
        ordinal,
        data_type: "int".into(),
        nullable: true,
        default: None,
        primary_key: false,
        identity: None,
        generated: None,
        comment: None,
    };
    put(
        &mut h,
        SchemaKey::Columns("big".into(), "t_00003".into()),
        SchemaData::Columns(vec![column("id", 1), column("Status", 2)]),
    );
    // The open tab is on another connection.
    h.state_mut().tabs[0].connection = Some(e.small);
    h.state_mut().tabs[0].text = "SELECT 1;".into();
    h.run_steps(2);
    h.get_by_label("big").click();
    h.run_steps(4);

    let drag = |h: &mut Harness<'_, SqailApp>, to: egui::Pos2| {
        let from = h.get_by_label("⊞ t_00003").rect().center();
        h.hover_at(from);
        h.step();
        h.drag_at(from);
        h.step();
        for i in 1..=6 {
            h.hover_at(from + (to - from) * (i as f32 / 6.0));
            h.step();
        }
        h.drop_at(to);
        h.run_steps(4);
    };
    let plus = h.get_by_label("+").rect();

    // On the status bar: nothing.
    drag(&mut h, egui::pos2(900.0, 795.0));
    assert_eq!(h.state().tabs.len(), 1);

    // On the empty part of the strip, then on a tab in it.
    let on_tab = h.get_by_label("Query 1 •").rect().center();
    for (n, to) in [(2, plus.center() + egui::vec2(200.0, 0.0)), (3, on_tab)] {
        drag(&mut h, to);
        let app = h.state();
        assert_eq!(app.tabs.len(), n);
        assert_eq!(app.active, n - 1);
        let tab = &app.tabs[n - 1];
        assert_eq!(tab.title, "t_00003");
        assert_eq!(tab.connection, Some(BIG.parse().unwrap()));
        assert_eq!(
            tab.text,
            "SELECT\n  id,\n  \"Status\"\nFROM\n  big.t_00003;"
        );
        assert!(tab.run.is_none(), "not run");
        assert_eq!(app.tabs[0].text, "SELECT 1;");
    }
}
