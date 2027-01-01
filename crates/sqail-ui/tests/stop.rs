//! The Stop button, through the real app and an in-process service with an
//! SQLite database. The app reaches the service through a small proxy that
//! can hold back everything, as a stalled connection or server would.

use std::time::{Duration, Instant};

use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use sqail_client::proto::{ConnectionInput, ConnectionParams, SqliteParams};
use sqail_client::{Client, Target, Trust};
use sqail_ui::SqailApp;
use sqail_ui::results::Run;
use sqail_ui::settings::{ServiceProfile, Settings};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

/// Endless rows: they arrive until the query is stopped.
const ENDLESS: &str = "WITH RECURSIVE r(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM r) \
                       SELECT i, 'row ' || i FROM r";

/// Forward one direction while `open` is true.
async fn forward(
    mut from: impl AsyncReadExt + Unpin,
    mut to: impl AsyncWriteExt + Unpin,
    mut open: watch::Receiver<bool>,
) {
    let mut buf = vec![0; 16 * 1024];
    while let Ok(n @ 1..) = from.read(&mut buf).await {
        if open.wait_for(|o| *o).await.is_err() || to.write_all(&buf[..n]).await.is_err() {
            return;
        }
    }
}

struct Env {
    h: Harness<'static, SqailApp>,
    /// False holds back all traffic between the app and the service.
    link: watch::Sender<bool>,
    /// Lists the service's sessions, past the proxy.
    sessions: reqwest::RequestBuilder,
    rt: tokio::runtime::Runtime,
    _server: sqail_service::Server,
    _dir: tempfile::TempDir,
}

impl Env {
    fn new() -> Self {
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
        let token = server.bootstrap_token.clone().unwrap();
        let client = Client::new(&Target {
            url: format!("https://{}", server.addr),
            token: token.clone(),
            trust: Trust::Pinned(server.fingerprint.clone()),
            identity: None,
        })
        .unwrap();
        rt.block_on(client.create_connection(&ConnectionInput {
            name: "db".into(),
            params: ConnectionParams::Sqlite(SqliteParams {
                path: dir.path().join("x.db").to_string_lossy().into(),
                create: true,
            }),
            password: None,
            ssl_client_key: None,
            read_only: false,
            confirm_writes: None,
            color: None,
            environment: None,
            folder: None,
        }))
        .unwrap();

        let sessions = reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .unwrap()
            .get(format!("https://{}/v1/sessions", server.addr))
            .bearer_auth(&token);

        let link = watch::Sender::new(true);
        let listener = rt.block_on(TcpListener::bind("127.0.0.1:0")).unwrap();
        let url = format!("https://{}", listener.local_addr().unwrap());
        let (service, open) = (server.addr, link.subscribe());
        rt.spawn(async move {
            while let Ok((app, _)) = listener.accept().await {
                let (app_read, app_write) = app.into_split();
                let (read, write) = TcpStream::connect(service).await.unwrap().into_split();
                tokio::spawn(forward(app_read, write, open.clone()));
                tokio::spawn(forward(read, app_write, open.clone()));
            }
        });

        sqail_ui::settings::override_config_dir(dir.path().join("ui"));
        sqail_ui::secrets::force_file_store();
        let mut settings = Settings {
            max_rows: 5_000_000,
            ..Default::default()
        };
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

        let h = Harness::builder()
            .with_size([1280.0, 800.0])
            .build_eframe(|cc| SqailApp::new(cc));
        let mut env = Self {
            h,
            link,
            sessions,
            rt,
            _server: server,
            _dir: dir,
        };
        env.wait("connections", |a| !a.service.connections.is_empty());
        let id = env.h.state().service.connections[0].id;
        env.h.state_mut().tabs[0].connection = Some(id);
        env
    }

    fn wait(&mut self, what: &str, done: impl Fn(&SqailApp) -> bool) {
        let start = Instant::now();
        while !done(self.h.state()) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "timed out waiting for {what}"
            );
            self.h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
        self.h.step();
    }

    fn start(&mut self, sql: &str) {
        self.h.state_mut().tabs[0].text = sql.into();
        self.h.step();
        self.h.key_press_modifiers(Modifiers::COMMAND, Key::Enter);
        self.h.step();
        assert_eq!(self.run().sql, sql, "a new run");
    }

    fn run(&self) -> &Run {
        self.h.state().tabs[0].run.as_ref().unwrap()
    }

    /// Click the button `label` in the toolbar.
    fn click(&mut self, label: &str) {
        let button = self.h.get_all_by_label(label).next().unwrap();
        button.click();
        self.h.step();
    }

    /// Save a screenshot to `target/ui-shots/`, where there is a GPU adapter.
    fn shot(&mut self, name: &str) {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/ui-shots");
        std::fs::create_dir_all(dir).unwrap();
        match self.h.render() {
            Ok(img) => img.save(format!("{dir}/{name}.png")).unwrap(),
            Err(e) => eprintln!("no screenshot {name}: {e}"),
        }
    }

    /// Wait until the service has no sessions left.
    fn no_sessions(&mut self) {
        let start = Instant::now();
        loop {
            let list = self.sessions.try_clone().unwrap();
            let open: Vec<serde_json::Value> = self
                .rt
                .block_on(async { list.send().await?.json().await })
                .unwrap();
            if open.is_empty() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "session left");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

fn ended(a: &SqailApp) -> bool {
    a.tabs[0].run.as_ref().is_some_and(|r| !r.running)
}

/// Rows still on their way when Stop is pressed are not added, and the tab
/// says that it is stopping.
#[test]
fn stop_freezes_a_large_result() {
    let mut e = Env::new();
    e.start(ENDLESS);
    e.wait("rows", |a| {
        a.tabs[0].run.as_ref().unwrap().total_rows() > 5_000
    });
    // Held, so the end of the stream can't come before the checks.
    e.link.send_replace(false);
    e.click("■ Stop");
    let rows = e.run().total_rows();
    e.h.step();
    assert!(e.run().running);
    assert_eq!(e.h.get_all_by_label("■ Stopping…").count(), 2);
    e.shot("stopping");
    e.link.send_replace(true);

    e.wait("the query to stop", ended);
    assert!(e.run().cancelled);
    assert_eq!(e.run().total_rows(), rows, "no rows after Stop");

    // The tab kept its session and runs the next query on it.
    let session = e.h.state().tabs[0].session;
    assert!(session.is_some());
    e.start("SELECT 1");
    e.wait("the next query", ended);
    assert!(!e.run().failed && !e.run().cancelled);
    assert_eq!(e.h.state().tabs[0].session, session);
}

/// Esc right after starting a query, before the service has answered (#80).
#[test]
fn stop_right_after_starting() {
    let mut e = Env::new();
    // Once while the session opens, once with the session open already.
    for _ in 0..2 {
        e.start(ENDLESS);
        e.h.key_press(Key::Escape);
        e.wait("the query to stop", ended);
        assert!(e.run().cancelled);
        e.start("SELECT 1");
        e.wait("the next query", ended);
        assert!(!e.run().failed);
    }
}

/// Stop while the session opens (a slow sign-in) ends the run at once. The
/// session that opens later is closed.
#[test]
fn stop_while_connecting() {
    let mut e = Env::new();
    e.link.send_replace(false);
    e.start(ENDLESS);
    e.click("■ Stop");
    e.wait("the run to end", ended);
    assert!(e.run().cancelled);
    e.link.send_replace(true);
    std::thread::sleep(Duration::from_millis(300));
    e.h.run_steps(3);
    assert_eq!(e.h.state().tabs[0].session, None);
    e.no_sessions();
}

/// When the service or the server does not react, the tab can stop waiting.
/// That gives up its session.
#[test]
fn stop_now_when_nothing_answers() {
    let mut e = Env::new();
    e.start(ENDLESS);
    e.wait("rows", |a| a.tabs[0].run.as_ref().unwrap().total_rows() > 0);
    e.link.send_replace(false);
    e.click("■ Stop");
    e.wait("the patience to run out", |a| {
        a.tabs[0].run.as_ref().unwrap().can_abandon()
    });
    // Esc held down must not give up the session.
    e.h.key_press(Key::Escape);
    e.h.step();
    assert!(e.run().running);

    e.shot("stop-now");

    e.click("■ Stop now");
    assert!(!e.run().running && e.run().cancelled);
    assert!(
        e.run()
            .messages
            .iter()
            .any(|m| m.text.contains("closed this tab's session"))
    );
    assert_eq!(e.h.state().tabs[0].session, None);
    assert_eq!(e.h.state().history.entries.len(), 1);

    e.link.send_replace(true);
    e.no_sessions();
    e.start("SELECT 1");
    e.wait("the next query", ended);
    assert!(!e.run().failed && !e.run().cancelled);
    assert_eq!(e.h.state().history.entries.len(), 2);
}
