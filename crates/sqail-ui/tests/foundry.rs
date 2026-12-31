//! The assistant with a model in Azure Foundry: real tools against a SQLite
//! database, and a fake Foundry resource that replays recorded answers. No
//! AI involved.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};
use sqail_client::proto::{ConnectionInput, ConnectionParams, QueryRequest, SqliteParams};
use sqail_client::{Client, On, Target, Trust};
use sqail_ui::SqailApp;
use sqail_ui::app::ServiceStatus;
use sqail_ui::assistant::Entry;
use sqail_ui::assistant::cli::{Limits, Outcome, Provider};
use sqail_ui::assistant::foundry::{self, Chat, Deployment, Endpoint};
use sqail_ui::assistant::stream::Event;
use sqail_ui::settings::{ServiceProfile, Settings};
use tokio::sync::oneshot;
use uuid::Uuid;

const KEY: &str = "secret-foundry-key";
const QUERY: &str = "SELECT max(score) AS best FROM people";

/// What the fake resource got: path, headers (lowercase) and body.
#[derive(Clone, Debug)]
struct Got {
    path: String,
    headers: String,
    body: Value,
}

struct Reply {
    status: u16,
    headers: &'static str,
    body: String,
    /// Keep the connection open after the body, as if more is to come.
    hang: bool,
}

fn sse(events: &[Value]) -> Reply {
    Reply {
        status: 200,
        headers: "content-type: text/event-stream\r\n",
        body: events.iter().map(|e| format!("data: {e}\n\n")).collect(),
        hang: false,
    }
}

fn error(status: u16, body: Value) -> Reply {
    Reply {
        status,
        headers: "retry-after: 0\r\n",
        body: body.to_string(),
        hang: false,
    }
}

/// A resource that gives `replies` in order.
fn resource(replies: Vec<Reply>) -> (String, Arc<Mutex<Vec<Got>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let got = Arc::new(Mutex::new(Vec::new()));
    let log = got.clone();
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for reply in replies {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                assert!(reader.read_line(&mut head).unwrap() > 0);
            }
            let head = head.to_lowercase();
            let length = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length: "))
                .unwrap()
                .parse()
                .unwrap();
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            log.lock().unwrap().push(Got {
                path: head.split(' ').nth(1).unwrap().into(),
                headers: head,
                body: serde_json::from_slice(&body).unwrap(),
            });
            let mut stream = stream;
            write!(
                stream,
                "HTTP/1.1 {} X\r\n{}connection: close\r\n\r\n{}",
                reply.status, reply.headers, reply.body
            )
            .unwrap();
            stream.flush().unwrap();
            if reply.hang {
                open.push(stream);
            }
        }
        // Until the test ends.
        std::thread::sleep(Duration::from_secs(if open.is_empty() { 0 } else { 60 }));
    });
    (url, got)
}

struct Fixture {
    dir: tempfile::TempDir,
    rt: tokio::runtime::Runtime,
    _server: sqail_service::Server,
    service: ServiceProfile,
    token: String,
    connection: Uuid,
}

fn fixture() -> Fixture {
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
    let connection = rt.block_on(async {
        let id = client
            .create_connection(&ConnectionInput {
                name: "people db".into(),
                params: ConnectionParams::Sqlite(SqliteParams {
                    path: dir.path().join("people.db").to_string_lossy().into(),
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
            .id;
        for sql in [
            "CREATE TABLE people (name TEXT, score REAL)",
            "INSERT INTO people VALUES ('Ada', 9.5), ('Bob', 7)",
        ] {
            client
                .query_all(On::Connection(id), &QueryRequest::new(sql))
                .await
                .unwrap();
        }
        id
    });
    let service = ServiceProfile {
        name: "test".into(),
        url,
        fingerprint: Some(server.fingerprint.clone()),
        local: false,
        client_cert: None,
        client_key: None,
    };
    Fixture {
        dir,
        rt,
        _server: server,
        service,
        token,
        connection,
    }
}

impl Fixture {
    fn request(&self, endpoint: &str, name: &str, chat: &Chat, prompt: &str) -> foundry::Request {
        foundry::Request {
            deployment: Deployment {
                endpoint: Endpoint::parse(endpoint).unwrap(),
                name: name.into(),
            },
            api_key: KEY.into(),
            instructions: "INSTR".into(),
            prompt: prompt.into(),
            chat: chat.clone(),
            service: self.service.clone(),
            token: self.token.clone(),
            connection: self.connection,
            max_rows: 20,
            limits: Limits::default(),
        }
    }

    fn turn(
        &self,
        endpoint: &str,
        name: &str,
        chat: &Chat,
        prompt: &str,
    ) -> (Vec<Event>, anyhow::Result<Outcome>) {
        let mut events = Vec::new();
        let (_stop, stopped) = oneshot::channel();
        let req = self.request(endpoint, name, chat, prompt);
        let result = self
            .rt
            .block_on(foundry::run(req, |e| events.push(e), stopped));
        (events, result)
    }
}

fn said(events: &[Event]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            Event::TextDelta(t) => Some(t.as_str()),
            _ => None,
        })
        .collect()
}

/// A Responses API answer that calls `run_query`.
fn responses_call() -> Reply {
    let reasoning =
        json!({"type": "reasoning", "id": "rs_1", "summary": [], "encrypted_content": "opaque"});
    let call = json!({"type": "function_call", "id": "fc_1", "call_id": "call_1", "name": "run_query",
        "arguments": json!({"sql": QUERY}).to_string()});
    sse(&[
        json!({"type": "response.created", "response": {"id": "resp_1"}}),
        json!({"type": "response.output_item.done", "output_index": 0, "item": reasoning}),
        json!({"type": "response.output_item.done", "output_index": 1, "item": call}),
        json!({"type": "response.completed", "response": {"status": "completed", "incomplete_details": null}}),
    ])
}

fn responses_text(text: &str) -> Reply {
    let item = json!({"type": "message", "id": "msg_1", "role": "assistant", "status": "completed",
        "content": [{"type": "output_text", "text": text, "annotations": []}]});
    let (a, b) = text.split_at(5);
    sse(&[
        json!({"type": "response.output_item.added", "item": {"type": "message", "content": []}}),
        json!({"type": "response.output_text.delta", "delta": a}),
        json!({"type": "response.output_text.delta", "delta": b}),
        json!({"type": "response.output_item.done", "item": item}),
        json!({"type": "response.completed", "response": {"status": "completed"}}),
    ])
}

fn step_until(h: &mut Harness<'_, SqailApp>, what: &str, done: impl Fn(&SqailApp) -> bool) {
    let start = Instant::now();
    while !done(h.state()) {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out waiting for {what}; conversation: {:?}",
            h.state().assistant.entries
        );
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    h.step();
}

fn shot(h: &mut Harness<'_, SqailApp>, name: &str) {
    let shots = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/ui-shots");
    std::fs::create_dir_all(&shots).unwrap();
    if let Ok(img) = h.render() {
        img.save(shots.join(format!("{name}.png"))).unwrap();
    }
}

/// From an empty configuration to a follow-up question, in the real app.
#[test]
fn set_up_in_settings_and_ask() {
    let f = fixture();
    let (endpoint, got) = resource(vec![
        responses_call(),
        responses_text("The best score is 9.5:\n```sql\nSELECT 1\n```\n"),
        responses_text("Ada has it."),
    ]);
    let ui_dir = f.dir.path().join("ui");
    sqail_ui::settings::override_config_dir(ui_dir.clone());
    sqail_ui::secrets::force_file_store();
    let mut settings = Settings::default();
    settings.upsert_service(f.service.clone());
    settings.assistant.open = true;
    settings.assistant.provider = Provider::AzureFoundry;
    settings.save();
    sqail_ui::secrets::save_token(&f.service.url, &f.token).unwrap();
    let mut h = Harness::builder()
        .with_size([1400.0, 850.0])
        .build_eframe(|cc| SqailApp::new(cc));
    step_until(&mut h, "service", |a| {
        a.service.status == ServiceStatus::Connected && !a.service.connections.is_empty()
    });
    h.state_mut().tabs[0].connection = Some(f.connection);
    h.step();

    // Not set up yet: it says so, and the question stays.
    h.state_mut().assistant.input = "What is the best score?".into();
    h.step();
    h.get_by_label("Send").click();
    h.run_steps(3);
    assert!(
        matches!(h.state().assistant.entries.last(),
            Some(Entry::Error(e)) if e.contains("No Azure Foundry endpoint")),
        "{:?}",
        h.state().assistant.entries
    );
    assert_eq!(h.state().assistant.input, "What is the best score?");

    h.get_by_label("Set up…").click();
    h.run_steps(3);
    for (field, text) in [
        ("Endpoint", format!("{endpoint}/api/projects/p1")),
        ("Deployment", "my-gpt".into()),
        ("API key", KEY.into()),
    ] {
        h.get_by_label(field).focus();
        h.run_steps(2);
        h.get_by_label(field).type_text(&text);
        h.run_steps(2);
    }
    h.get_by_label("Save key").click();
    let start = Instant::now();
    while h.query_by_label_contains("✔ Saved:").is_none() {
        assert!(start.elapsed() < Duration::from_secs(20), "key not saved");
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    shot(&mut h, "18-settings-foundry");
    h.get_by_label("Close").click();
    // The window takes clicks until it has faded out.
    h.run_steps(8);
    let saved = std::fs::read_to_string(ui_dir.join("settings.toml")).unwrap();
    assert!(saved.contains("provider = \"azure_foundry\""), "{saved}");
    assert!(saved.contains("foundry_deployment = \"my-gpt\""), "{saved}");
    assert!(!saved.contains(KEY), "the key is not a setting");

    h.get_by_label("Send").click();
    step_until(&mut h, "the answer", |a| {
        !a.assistant.is_running() && matches!(a.assistant.entries.last(), Some(Entry::Answer(_)))
    });
    let entries = h.state().assistant.entries.clone();
    let n = entries.len();
    assert!(
        matches!(&entries[n - 2], Entry::Tool { name, result: Some((r, false)), .. }
            if name == "run_query" && r.contains("9.5")),
        "{entries:?}"
    );
    assert!(
        matches!(&entries[n - 1], Entry::Answer(a) if a.starts_with("The best score is 9.5:")),
        "{entries:?}"
    );
    h.get_by_label("Insert");
    shot(&mut h, "19-assistant-foundry");

    h.state_mut().assistant.input = "Who has it?".into();
    h.step();
    h.get_by_label("Send").click();
    step_until(&mut h, "the second answer", |a| {
        !a.assistant.is_running() && a.assistant.entries.len() == n + 2
    });

    let got = got.lock().unwrap().clone();
    assert_eq!(got.len(), 3);
    for g in &got {
        assert_eq!(g.path, "/openai/v1/responses");
        assert!(g.headers.contains(&format!("api-key: {KEY}")));
        assert_eq!(g.body["model"], "my-gpt");
        assert_eq!(g.body["store"], false);
        assert_eq!(g.body["tools"].as_array().unwrap().len(), 5);
        // The beginning never changes, so it can be cached.
        assert_eq!(g.body["tools"], got[0].body["tools"]);
        assert_eq!(g.body["instructions"], got[0].body["instructions"]);
    }
    // The follow-up brings the whole conversation along.
    let input = got[2].body["input"].as_array().unwrap();
    let kinds: Vec<&str> = input
        .iter()
        .map(|i| i["type"].as_str().or(i["role"].as_str()).unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "user",
            "reasoning",
            "function_call",
            "function_call_output",
            "message",
            "user"
        ]
    );
    assert_eq!(input[3]["call_id"], "call_1");
    assert!(input[3]["output"].as_str().unwrap().contains("9.5"));
}

#[test]
fn a_deployment_without_the_responses_api_gets_chat_completions() {
    let f = fixture();
    let delta = |d: Value, stop: Value| json!({"choices": [{"index": 0, "delta": d, "finish_reason": stop}]});
    let (endpoint, got) = resource(vec![
        error(
            400,
            json!({"error": {"code": "BadRequest", "message": "Model not supported"}}),
        ),
        // A write is refused, whatever the model.
        sse(&[
            delta(
                json!({"tool_calls": [{"index": 0, "id": "c1", "type": "function",
                    "function": {"name": "run_query", "arguments": "{\"sql\": \"DELETE FROM people\"}"}}]}),
                Value::Null,
            ),
            delta(json!({}), "tool_calls".into()),
        ]),
        // Over the rate limit: asked again.
        error(
            429,
            json!({"error": {"code": "429", "message": "slow down"}}),
        ),
        sse(&[
            delta(json!({"content": "I can only read."}), Value::Null),
            delta(json!({}), "stop".into()),
        ]),
        sse(&[
            delta(json!({"content": "Yes."}), Value::Null),
            delta(json!({}), "stop".into()),
        ]),
    ]);
    let chat = Chat::default();
    let (events, result) = f.turn(&endpoint, "mistral", &chat, "Delete everyone");
    result.unwrap();
    assert!(
        events.iter().any(
            |e| matches!(e, Event::ToolResult { text, is_error: true, .. } if text.contains("refused"))
        ),
        "{events:?}"
    );
    assert_eq!(said(&events), "I can only read.");
    // The next turn goes there directly.
    let (events, result) = f.turn(&endpoint, "mistral", &chat, "Sure?");
    result.unwrap();
    assert_eq!(said(&events), "Yes.");
    let got = got.lock().unwrap().clone();
    let paths: Vec<&str> = got.iter().map(|g| g.path.as_str()).collect();
    let api = "/openai/v1/chat/completions";
    assert_eq!(paths, ["/openai/v1/responses", api, api, api, api]);
    let roles: Vec<&str> = got[4].body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(
        roles,
        ["system", "user", "assistant", "tool", "assistant", "user"]
    );
}

#[test]
fn claude_deployments() {
    let f = fixture();
    let tool = |i: u64, id: &str, sql: &str| {
        [
            json!({"type": "content_block_start", "index": i, "content_block": {"type": "tool_use", "id": id, "name": "run_query", "input": {}}}),
            json!({"type": "content_block_delta", "index": i, "delta": {"type": "input_json_delta", "partial_json": json!({"sql": sql}).to_string()}}),
            json!({"type": "content_block_stop", "index": i}),
        ]
    };
    let end = |why: &str| {
        [
            json!({"type": "message_delta", "delta": {"stop_reason": why}}),
            json!({"type": "message_stop"}),
        ]
    };
    let mut calls = vec![json!({"type": "message_start", "message": {"id": "m1"}})];
    calls.extend(tool(0, "t1", QUERY));
    calls.extend(tool(1, "t2", "SELECT nope FROM people"));
    calls.extend(end("tool_use"));
    let mut answer = vec![
        json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
        json!({"type": "ping"}),
        json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "9.5"}}),
        json!({"type": "content_block_stop", "index": 0}),
    ];
    answer.extend(end("end_turn"));
    let (endpoint, got) = resource(vec![sse(&calls), sse(&answer)]);
    let (events, result) = f.turn(&endpoint, "claude-sonnet-5-6", &Chat::default(), "Best?");
    result.unwrap();
    assert_eq!(said(&events), "9.5");
    let got = got.lock().unwrap().clone();
    assert_eq!(got[0].path, "/anthropic/v1/messages");
    assert!(got[0].headers.contains("anthropic-version: 2026-10-21"));
    // Both results in one message, the failed one marked.
    let messages = got[1].body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3);
    let results = messages[2]["content"].as_array().unwrap();
    assert_eq!(results[0]["tool_use_id"], "t1");
    assert!(results[0]["content"].as_str().unwrap().contains("9.5"));
    assert_eq!(results[1]["is_error"], true);
}

#[test]
fn a_wrong_key_can_be_put_right_and_a_turn_stopped() {
    let f = fixture();
    let (bad, _) = resource(vec![error(
        401,
        json!({"error": {"code": "401", "message": "invalid subscription key"}}),
    )]);
    let chat = Chat::default();
    let (_, result) = f.turn(&bad, "gpt", &chat, "Hello?");
    let e = format!("{:#}", result.err().unwrap());
    assert!(
        e.contains("invalid subscription key") && e.contains("Check the API key"),
        "{e}"
    );
    assert!(!e.contains(KEY));

    // The same chat goes on with the corrected settings.
    let mut half = sse(&[json!({"type": "response.output_text.delta", "delta": "Well"})]);
    half.hang = true;
    let (endpoint, got) = resource(vec![half, responses_text("Hello there")]);
    let (stop, stopped) = oneshot::channel();
    let mut stop = Some(stop);
    let req = f.request(&endpoint, "gpt", &chat, "Hello?");
    let start = Instant::now();
    let outcome = f.rt.block_on(foundry::run(
        req,
        |_| {
            let _ = stop.take().map(|s| s.send(()));
        },
        stopped,
    ));
    assert!(matches!(outcome, Ok(Outcome::Stopped)));
    assert!(start.elapsed() < Duration::from_secs(10));

    let (events, result) = f.turn(&endpoint, "gpt", &chat, "In short");
    result.unwrap();
    assert_eq!(said(&events), "Hello there");
    // What was asked before the stop is still known; the failed one is not
    // there twice.
    let got = got.lock().unwrap().clone();
    assert_eq!(
        got[1].body["input"],
        json!([{"role": "user", "content": "Hello?"}, {"role": "user", "content": "In short"}])
    );
}
