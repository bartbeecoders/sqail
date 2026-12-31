//! The screenshots on sqail.io, taken from the real app against a demo shop in
//! a throwaway database on the test PostgreSQL (`scripts/db.sh up`), so they
//! can be redone for a release. Run it with `scripts/portal-shots.sh`; without
//! `SQAIL_PORTAL_SHOTS` (the folder to write to) the test does nothing.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use sqail_client::proto::{
    ConnectionInput, ConnectionParams, MssqlAuth, MssqlEncrypt, MssqlParams, PgSslMode,
    PostgresParams, QueryEvent, QueryRequest, SqliteParams,
};
use sqail_client::{Client, On, Target, Trust};
use sqail_ui::SqailApp;
use sqail_ui::app::ServiceStatus;
use sqail_ui::settings::{ServiceProfile, Settings, ThemePref};

const DEMO_DB: &str = "sqail_portal_demo";

const SCHEMA: &str = r#"
CREATE SCHEMA shop;
CREATE TYPE shop.order_status AS ENUM ('new', 'paid', 'shipped', 'cancelled');
CREATE SEQUENCE shop.invoice_number START 20260001;
CREATE TABLE shop.customers (
    id serial PRIMARY KEY, name text NOT NULL, email text NOT NULL UNIQUE,
    city text NOT NULL, country char(2) NOT NULL DEFAULT 'BE', since date NOT NULL);
CREATE TABLE shop.products (
    id serial PRIMARY KEY, sku varchar(16) NOT NULL UNIQUE, name text NOT NULL,
    category text NOT NULL, price numeric(10,2) NOT NULL, stock int NOT NULL DEFAULT 0,
    active boolean NOT NULL DEFAULT true);
CREATE TABLE shop.orders (
    id serial PRIMARY KEY, customer_id int NOT NULL REFERENCES shop.customers(id),
    ordered_at timestamp NOT NULL, status shop.order_status NOT NULL DEFAULT 'new');
CREATE INDEX ix_orders_customer ON shop.orders(customer_id);
CREATE INDEX ix_orders_ordered_at ON shop.orders(ordered_at DESC);
CREATE TABLE shop.order_items (
    order_id int NOT NULL REFERENCES shop.orders(id) ON DELETE CASCADE,
    product_id int NOT NULL REFERENCES shop.products(id),
    quantity int NOT NULL, unit_price numeric(10,2) NOT NULL,
    PRIMARY KEY (order_id, product_id));
CREATE TABLE shop.page_views (
    id bigint PRIMARY KEY, viewed_at timestamp NOT NULL, customer_id int,
    path text NOT NULL, duration_ms int NOT NULL, browser text NOT NULL);
CREATE VIEW shop.monthly_revenue AS
    SELECT date_trunc('month', o.ordered_at)::date AS month, sum(i.quantity * i.unit_price) AS revenue
    FROM shop.orders o JOIN shop.order_items i ON i.order_id = o.id GROUP BY 1;
CREATE FUNCTION shop.orders_of(customer int) RETURNS SETOF shop.orders
    LANGUAGE sql STABLE AS 'SELECT * FROM shop.orders WHERE customer_id = customer';
CREATE FUNCTION shop.touch_stock() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN RETURN NEW; END';
CREATE TRIGGER order_items_stock AFTER INSERT ON shop.order_items
    FOR EACH ROW EXECUTE FUNCTION shop.touch_stock();
INSERT INTO shop.products (sku, name, category, price, stock) VALUES
    ('TEA-001', 'Earl Grey, loose leaf', 'Tea', 8.50, 120), ('TEA-002', 'Sencha', 'Tea', 11.25, 64),
    ('TEA-003', 'Rooibos vanilla', 'Tea', 7.95, 88), ('COF-001', 'Ethiopia Yirgacheffe', 'Coffee', 14.90, 42),
    ('COF-002', 'House espresso', 'Coffee', 12.50, 210), ('COF-003', 'Decaf Colombia', 'Coffee', 13.75, 35),
    ('MUG-001', 'Stoneware mug', 'Kitchen', 16.00, 75), ('MUG-002', 'Double-wall glass', 'Kitchen', 19.50, 18),
    ('POT-001', 'Cast iron teapot', 'Kitchen', 54.00, 9), ('GRD-001', 'Hand grinder', 'Kitchen', 79.00, 14),
    ('KET-001', 'Gooseneck kettle', 'Kitchen', 64.95, 22), ('CHO-001', 'Dark chocolate 72%', 'Food', 4.25, 300);
INSERT INTO shop.customers (name, email, city, country, since)
SELECT f || ' ' || l, lower(f || '.' || l || '@example.com'), c[1], c[2], date '2024-01-08' + (n * 37 % 700)
FROM (SELECT f, l, (row_number() OVER ())::int AS n FROM
    unnest(ARRAY['Emma','Noah','Louise','Arthur','Olivia','Jules','Mila','Finn','Lena','Hugo','Nora','Oscar','Alice','Victor','Ines','Leon']) f,
    unnest(ARRAY['Janssens','Peeters','Dubois','Vermeer','Schmidt','Moreau','Bakker','Claes','Fischer','Lambert']) l) x,
    LATERAL (SELECT (ARRAY[ARRAY['Antwerp','BE'],ARRAY['Ghent','BE'],ARRAY['Utrecht','NL'],ARRAY['Lille','FR'],ARRAY['Cologne','DE'],ARRAY['Brussels','BE'],ARRAY['Rotterdam','NL']])[1 + n % 7 : 1 + n % 7] AS a) y,
    LATERAL (SELECT ARRAY[a[1][1], a[1][2]] AS c) z;
INSERT INTO shop.orders (customer_id, ordered_at, status)
SELECT 1 + ((g::bigint * g * 7 + g * 13) % 160)::int, timestamp '2026-12-18 17:42:10' - g * interval '53 minutes 17 seconds',
    (CASE WHEN g < 40 THEN 'new' WHEN g < 160 THEN 'paid' WHEN g % 23 = 0 THEN 'cancelled' ELSE 'shipped' END)::shop.order_status
FROM generate_series(1, 9000) g;
INSERT INTO shop.order_items (order_id, product_id, quantity, unit_price)
SELECT DISTINCT ON (o.id, p.id) o.id, p.id, 1 + (o.id * k) % 3, p.price
FROM shop.orders o CROSS JOIN generate_series(1, 3) k JOIN shop.products p ON p.id = 1 + (o.id * k * 5 + k) % 12;
INSERT INTO shop.page_views
SELECT g, timestamp '2026-12-18 18:00:00' - g * interval '2.7 seconds', CASE WHEN g % 3 = 0 THEN NULL ELSE 1 + g % 160 END,
    (ARRAY['/','/tea','/coffee','/kitchen','/cart','/checkout','/product/tea-002','/product/grd-001'])[1 + (g::bigint * 31 % 8)::int],
    120 + (g::bigint * 7919 % 4200)::int, (ARRAY['Firefox','Chrome','Safari','Edge'])[1 + (g::bigint * 17 / 5 % 4)::int]
FROM generate_series(1, 1000000) g;
ANALYZE;
"#;

const TOP_CUSTOMERS: &str = "-- Best customers of the last 90 days
SELECT c.name, c.city, c.country,
       count(DISTINCT o.id)            AS orders,
       sum(i.quantity * i.unit_price)  AS revenue,
       max(o.ordered_at)               AS last_order
FROM shop.customers c
JOIN shop.orders o      ON o.customer_id = c.id
JOIN shop.order_items i ON i.order_id = o.id
WHERE o.ordered_at >= date '2026-12-18' - 90
  AND o.status <> 'cancelled'
GROUP BY c.id
ORDER BY revenue DESC;";

type App = Harness<'static, SqailApp>;

fn wait(h: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !done(h) {
        if start.elapsed() > Duration::from_secs(10) {
            shot(h, "timeout");
            panic!("timed out waiting for {what}");
        }
        h.step();
        std::thread::sleep(Duration::from_millis(15));
    }
    h.run_steps(6);
}

fn shot(h: &mut App, name: &str) {
    let dir = PathBuf::from(std::env::var_os("SQAIL_PORTAL_SHOTS").unwrap());
    std::fs::create_dir_all(&dir).unwrap();
    let img = h.render().expect("a GPU adapter");
    img.save(dir.join(format!("{name}.png"))).unwrap();
}

/// Run what `keys` starts and wait for it; it must succeed unless `fails`.
fn run(h: &mut App, keys: impl FnOnce(&mut App)) {
    let id = |h: &App| {
        let a = h.state();
        a.tabs[a.active].run.as_ref().map_or(0, |r| r.id)
    };
    let before = id(h);
    keys(h);
    wait(h, "a run", |h| {
        let a = h.state();
        a.tabs[a.active]
            .run
            .as_ref()
            .is_some_and(|r| r.id != before && !r.running)
    });
    let a = h.state();
    let r = a.tabs[a.active].run.as_ref().unwrap();
    let texts: Vec<_> = r.messages.iter().map(|m| &m.text).collect();
    assert!(!r.failed, "{texts:?}");
}

fn set_tab(h: &mut App, title: &str, sql: &str) {
    let a = h.state_mut();
    let i = a.active;
    a.tabs[i].title = title.into();
    a.tabs[i].text = sql.into();
    h.run_steps(3);
}

fn click(h: &mut App, label: &str) {
    h.get_by_label(label).click();
    h.run_steps(6);
}

fn drag(h: &mut App, from: egui::Pos2, to: egui::Pos2) {
    for (pos, pressed) in [(from, true), (to, false)] {
        h.hover_at(pos);
        h.run_steps(3);
        h.event(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        });
        h.run_steps(3);
    }
}

fn park_mouse(h: &mut App) {
    h.hover_at(egui::pos2(700.0, 6.0));
    h.run_steps(4);
}

/// A stand-in for the `claude` CLI that answers with `answer`, whose numbers
/// come from the demo database, after two of sqail's tool calls.
fn scripted_claude(dir: &Path, sql: &str, rows: &str, answer: &str) -> PathBuf {
    let tool = |id: &str, name: &str, input: serde_json::Value| {
        serde_json::json!({"type": "assistant", "message": {"id": id, "content": [
            {"type": "tool_use", "id": id, "name": name, "input": input}]}})
    };
    let result = |id: &str, text: &str| {
        serde_json::json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": id, "content": [{"type": "text", "text": text}]}]}})
    };
    let lines = [
        serde_json::json!({"type": "system", "subtype": "init", "session_id": "demo"}),
        tool(
            "t1",
            "mcp__sqail__describe_table",
            serde_json::json!({"schema": "shop", "table": "monthly_revenue"}),
        ),
        result("t1", "month date\nrevenue numeric"),
        tool(
            "t2",
            "mcp__sqail__run_query",
            serde_json::json!({"sql": sql}),
        ),
        result("t2", rows),
        serde_json::json!({"type": "stream_event", "event": {"type": "message_start", "message": {"id": "m"}}}),
        serde_json::json!({"type": "stream_event", "event": {"type": "content_block_delta",
            "delta": {"type": "text_delta", "text": answer}}}),
        serde_json::json!({"type": "result", "subtype": "success", "is_error": false, "result": "", "session_id": "demo"}),
    ];
    let mut script = String::from("#!/bin/sh\ncat > /dev/null\n");
    for l in lines {
        let l = l.to_string().replace('\'', "'\\''");
        script.push_str(&format!("printf '%s\\n' '{l}'\n"));
    }
    let path = dir.join("claude");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn postgres(database: &str) -> ConnectionParams {
    ConnectionParams::Postgres(PostgresParams {
        host: "127.0.0.1".into(),
        port: 55432,
        database: database.into(),
        user: "sqail".into(),
        ssl_mode: PgSslMode::Disable,
        ssl_root_cert: None,
        ssl_client_cert: None,
    })
}

fn input(name: &str, params: ConnectionParams, pw: Option<&str>) -> ConnectionInput {
    ConnectionInput {
        name: name.into(),
        params,
        password: pw.map(String::from),
        ssl_client_key: None,
        read_only: false,
        confirm_writes: None,
        color: None,
        environment: None,
        folder: None,
    }
}

#[test]
#[ignore = "takes the sqail.io screenshots: scripts/portal-shots.sh"]
fn portal_screenshots() {
    if std::env::var_os("SQAIL_PORTAL_SHOTS").is_none() {
        return;
    }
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

    let query = |on, sql: &str| {
        let mut req = QueryRequest::new(sql);
        req.timeout_ms = Some(120_000);
        let mut rows = Vec::new();
        for ev in rt.block_on(client.query_all(on, &req)).unwrap() {
            match ev {
                QueryEvent::Rows { rows: r, .. } => rows.extend(r),
                QueryEvent::Error { message, .. } => panic!("{message}"),
                _ => {}
            }
        }
        rows
    };
    let pw = Some("sqail_dev_pw");
    let maintenance = rt
        .block_on(client.create_connection(&input("maintenance", postgres("sqail_test"), pw)))
        .unwrap()
        .id;
    let drop_demo = format!("DROP DATABASE IF EXISTS {DEMO_DB} WITH (FORCE)");
    query(On::Connection(maintenance), &drop_demo);
    query(
        On::Connection(maintenance),
        &format!("CREATE DATABASE {DEMO_DB}"),
    );

    let mut shop = input("Webshop", postgres(DEMO_DB), pw);
    shop.color = Some("#c0392b".into());
    shop.environment = Some("production".into());
    let mut staging = input("Webshop staging", postgres(DEMO_DB), pw);
    staging.color = Some("#e0a030".into());
    staging.environment = Some("staging".into());
    let erp = input(
        "ERP",
        ConnectionParams::Mssql(MssqlParams {
            host: "127.0.0.1".into(),
            port: 51433,
            instance: None,
            database: Some("sqail_test".into()),
            auth: MssqlAuth::Sql {
                user: "sqail".into(),
            },
            encrypt: MssqlEncrypt::Required,
            trust_server_certificate: true,
        }),
        Some("Sqail2_dev!Passw0rd"),
    );
    let notes = input(
        "Field notes",
        ConnectionParams::Sqlite(SqliteParams {
            path: dir.path().join("notes.db").to_string_lossy().into(),
            create: true,
        }),
        None,
    );
    let shop = rt.block_on(client.create_connection(&shop)).unwrap().id;
    for c in [&staging, &erp, &notes] {
        rt.block_on(client.create_connection(c)).unwrap();
    }
    query(On::Connection(shop), SCHEMA);

    // The failing part must not leave the demo database behind.
    let taken = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rt.block_on(client.delete_connection(maintenance)).unwrap();
        take(&dir, &url, &server.fingerprint, &token, shop, &|sql| {
            query(On::Connection(shop), sql)
        });
    }));
    let maintenance = rt
        .block_on(client.create_connection(&input("maintenance", postgres("sqail_test"), pw)))
        .unwrap()
        .id;
    query(On::Connection(maintenance), &drop_demo);
    if let Err(e) = taken {
        std::panic::resume_unwind(e);
    }
}

fn take(
    dir: &tempfile::TempDir,
    url: &str,
    fingerprint: &str,
    token: &str,
    shop: uuid::Uuid,
    rows: &dyn Fn(&str) -> Vec<Vec<serde_json::Value>>,
) {
    // The assistant's numbers are the database's own.
    let by_month = "SELECT * FROM shop.monthly_revenue ORDER BY 1";
    let text = |v: &serde_json::Value| v.as_str().map_or_else(|| v.to_string(), String::from);
    let data: Vec<Vec<String>> = rows(by_month)
        .iter()
        .map(|r| r.iter().map(text).collect())
        .collect();
    let revenue = |r: &Vec<String>| r[1].parse::<f64>().unwrap();
    let mut best: Vec<_> = data.iter().collect();
    best.sort_by(|a, b| revenue(b).total_cmp(&revenue(a)));
    let table: String = best
        .iter()
        .take(5)
        .map(|r| format!("| {} | {} |\n", &r[0][..7], r[1]))
        .collect();
    let answer = format!(
        "**{}** was the best month, with {} in revenue. The top five:\n\n| Month | Revenue |\n|---|---|\n{table}\nTo see them yourself:\n\n```sql\nSELECT month, revenue\nFROM shop.monthly_revenue\nORDER BY revenue DESC\nLIMIT 5;\n```\n",
        &best[0][0][..7],
        best[0][1]
    );
    let plain: Vec<String> = data.iter().map(|r| r.join("\t")).collect();
    let claude = scripted_claude(dir.path(), by_month, &plain.join("\n"), &answer);

    sqail_ui::settings::override_config_dir(dir.path().join("ui"));
    sqail_ui::secrets::force_file_store();
    let mut settings = Settings {
        max_rows: 2_000_000,
        theme: ThemePref::Dark,
        ..Default::default()
    };
    settings.upsert_service(ServiceProfile {
        name: "local".into(),
        url: url.into(),
        fingerprint: Some(fingerprint.into()),
        local: false,
        client_cert: None,
        client_key: None,
    });
    settings.assistant.claude_path = Some(claude);
    settings.save();
    sqail_ui::secrets::save_token(url, token).unwrap();

    let mut h: App = Harness::builder()
        .with_size([1280.0, 800.0])
        .with_pixels_per_point(2.0)
        .build_eframe(|cc| SqailApp::new(cc));
    wait(&mut h, "connections", |h| {
        let s = &h.state().service;
        s.status == ServiceStatus::Connected && s.connections.len() == 4
    });
    let h = &mut h;
    h.state_mut().tabs[0].connection = Some(shop);

    // --- the editor: a query, its result, the schema tree -------------------
    click(h, "Webshop");
    wait(h, "schemas", |h| h.query_by_label("shop").is_some());
    if h.query_by_label("⊞ customers").is_none() {
        click(h, "shop");
    }
    wait(h, "tables", |h| h.query_by_label("⊞ customers").is_some());
    set_tab(h, "top customers", TOP_CUSTOMERS);
    run(h, |h| h.key_press_modifiers(Modifiers::COMMAND, Key::Enter));
    h.get_by_label("⊞ customers").click();
    wait(h, "columns", |h| h.query_by_label("Foreign keys").is_some());
    park_mouse(h);
    shot(h, "editor");

    // --- the filter: triggers, types and sequences in the tree ----------------
    h.get_by_label("⊞ customers").click();
    h.run_steps(4);
    h.state_mut().schema.filter = "order".into();
    h.run_steps(10);
    wait(h, "filtered tree", |h| {
        h.query_by_label("⊞ order_items").is_some() && h.query_by_label("⊞ customers").is_none()
    });
    park_mouse(h);
    shot(h, "schema");
    h.state_mut().schema.filter.clear();
    h.run_steps(10);

    // --- Explain analyze: the plan tree --------------------------------------
    click(h, "Query");
    let explain = "Explain analyze";
    let entry = h.get_by_label_contains(explain).rect().center();
    run(h, |h| {
        h.hover_at(entry);
        h.get_by_label_contains(explain).click();
    });
    // The plan needs more room than the pane's default: drag its top edge up.
    let top = h.get_by_label("Plan").rect().top() - 1.0;
    drag(h, egui::pos2(700.0, top), egui::pos2(700.0, 350.0));
    park_mouse(h);
    shot(h, "plan");

    // --- a million rows ----------------------------------------------------------
    h.key_press_modifiers(Modifiers::COMMAND, Key::T);
    h.run_steps(3);
    set_tab(h, "page views", "SELECT * FROM shop.page_views;");
    run(h, |h| h.key_press_modifiers(Modifiers::COMMAND, Key::Enter));
    h.get_by_label("2026-12-18 17:59:57.3").click();
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    h.run_steps(8);
    park_mouse(h);
    shot(h, "million-rows");

    // --- completion --------------------------------------------------------------
    h.key_press_modifiers(Modifiers::COMMAND, Key::T);
    h.run_steps(3);
    set_tab(h, "stock check", "");
    let role = egui::accesskit::Role::MultilineTextInput;
    h.get_by_role(role).click();
    h.run_steps(3);
    h.get_by_role(role).type_text(
        "SELECT p.name, sum(i.quantity) AS sold\nFROM shop.products p\nJOIN shop.order_items i ON i.product_id = p.id\nWHERE p.",
    );
    wait(h, "completion", |h| {
        let a = h.state();
        a.tabs[a.active]
            .completion
            .as_ref()
            .is_some_and(|p| p.items.iter().any(|i| i.label == "category"))
    });
    shot(h, "completion");
    h.key_press(Key::Escape);
    h.run_steps(3);
    let i = h.state().active;
    h.state_mut().tabs[i].completion = None;

    // --- the question before a dangerous statement --------------------------------
    set_tab(
        h,
        "clean up",
        "-- Remove cancelled orders\nDELETE FROM shop.orders\n-- WHERE status = 'cancelled'",
    );
    h.key_press(Key::F5);
    wait(h, "the question", |h| {
        h.query_by_label("Run anyway").is_some()
    });
    park_mouse(h);
    shot(h, "confirm");
    click(h, "Cancel");

    // --- editing: a changed cell, a pasted block, then the review ---------------
    set_tab(
        h,
        "products",
        "SELECT id, sku, name, category, price, stock, active\nFROM shop.products\nORDER BY id;",
    );
    run(h, |h| h.key_press_modifiers(Modifiers::COMMAND, Key::Enter));
    h.get_by_label_contains("Edit data").click();
    let i = h.state().active;
    h.state_mut().tabs[i].completion = None;
    wait(h, "edit mode", |h| {
        let a = h.state();
        a.tabs[a.active]
            .run
            .as_ref()
            .is_some_and(|r| r.edit.is_some())
    });
    h.get_by_label("8.50").click();
    h.run_steps(3);
    h.event(egui::Event::Paste("8.95\t96\n11.75\t140\n8.25\t72".into()));
    h.run_steps(6);
    h.get_by_label("Stoneware mug").click();
    h.run_steps(3);
    h.key_press(Key::F2);
    h.run_steps(3);
    h.key_press_modifiers(Modifiers::COMMAND, Key::A);
    h.event(egui::Event::Text("Stoneware mug, 35 cl".into()));
    h.step();
    h.key_press(Key::Enter);
    h.run_steps(4);
    park_mouse(h);
    shot(h, "editing");
    h.get_by_label_contains("Review & apply").click();
    h.run_steps(8);
    shot(h, "review");
    click(h, "Cancel");
    click(h, "Revert");
    click(h, "Done");

    // --- the assistant ------------------------------------------------------------
    h.state_mut().active = 0;
    h.state_mut().settings.assistant.open = true;
    h.run_steps(20);
    h.state_mut().assistant.input = "Which month brought in the most?".into();
    h.run_steps(2);
    h.get_by_label("Send").click();
    wait(h, "the answer", |h| {
        let a = &h.state().assistant;
        !a.is_running() && a.entries.len() >= 4
    });
    park_mouse(h);
    shot(h, "assistant");
    h.state_mut().settings.assistant.open = false;
    h.run_steps(20);

    // --- the table designer ---------------------------------------------------------
    h.get_by_label("⊞ products").click_secondary();
    h.run_steps(4);
    click(h, "Design table…");
    wait(h, "the designer", |h| {
        h.state()
            .designers
            .list
            .last()
            .is_some_and(|d| d.design.is_some() && !d.busy)
    });
    {
        let d = h.state_mut().designers.list[0].design.as_mut().unwrap();
        let c = d.add_column();
        let c = d.column_mut(c).unwrap();
        c.name = "organic".into();
        c.data_type = "boolean".into();
        c.default = "false".into();
    }
    h.run_steps(8);
    park_mouse(h);
    shot(h, "designer");
    h.state_mut().designers.list.clear();
    h.run_steps(6);

    // --- a light theme and pinned tabs ------------------------------------------------
    h.state_mut().tabs[0].pinned = true;
    sqail_ui::theme::apply(&h.ctx, ThemePref::CatppuccinLatte).unwrap();
    h.state_mut().active = 0;
    h.run_steps(6);
    run(h, |h| h.key_press_modifiers(Modifiers::COMMAND, Key::Enter));
    park_mouse(h);
    shot(h, "light-theme");
    sqail_ui::theme::apply(&h.ctx, ThemePref::Dark).unwrap();
    h.run_steps(4);

    // --- the command palette ------------------------------------------------------------
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::P);
    h.run_steps(6);
    shot(h, "palette");
    h.key_press(Key::Escape);
    h.run_steps(4);

    // --- importing a CSV file --------------------------------------------------------------
    let csv = dir.path().join("new-products.csv");
    std::fs::write(
        &csv,
        "SKU;Name;Category;Price;Stock\nTEA-004;Jasmine pearls;Tea;15.40;30\nCOF-004;Kenya AA;Coffee;15.90;25\n",
    )
    .unwrap();
    h.state_mut()
        .open_import(shop, "shop".into(), "products".into(), csv);
    wait(h, "the import mapping", |h| {
        h.query_by_label("First value").is_some()
    });
    shot(h, "import");
    click(h, "Close");

    // --- the connection form ------------------------------------------------------------------
    h.get_by_label("Webshop").click_secondary();
    h.run_steps(4);
    click(h, "Edit…");
    h.get_by_label("Test").click();
    wait(h, "the connection test", |h| {
        h.query_by_label_contains("Connected in").is_some()
    });
    shot(h, "connection");
}
