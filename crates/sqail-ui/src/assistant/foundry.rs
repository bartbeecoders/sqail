//! Models deployed in Azure Foundry, called directly with an API key. There
//! is no CLI here: sqail runs the conversation itself and gives the model the
//! same tools as `sqail mcp`, in this process.
//!
//! A Foundry resource speaks three APIs. OpenAI's Responses API is tried
//! first (the newest models take tools only there); a deployment that does
//! not support it gets Chat Completions; Claude deployments have Anthropic's
//! Messages API.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use futures::StreamExt;
use futures::future::join_all;
use reqwest::Url;
use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
use serde_json::{Value, json};
use sqail_client::{Identity, Target, Trust};
use tokio::sync::{Mutex, oneshot};
use uuid::Uuid;

use super::cli::{Limits, Outcome, minutes};
use super::mcp::{self, Backend, ServiceBackend};
use super::stream::Event;
use crate::settings::ServiceProfile;

/// Most requests of one turn: a model that keeps calling tools is stopped.
const MAX_ROUNDS: usize = 60;
/// Longest answer asked from a Claude deployment, which needs a limit.
const MAX_TOKENS: u64 = 32_000;
/// How often a request that was refused for load is sent again, and the
/// longest wait before that.
const RETRIES: u32 = 3;
const MAX_WAIT: Duration = Duration::from_secs(60);
/// Most characters of an error body that isn't JSON.
const ERROR_CHARS: usize = 500;

/// The API a deployment is called through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Api {
    Responses,
    Chat,
    Messages,
}

/// A Foundry resource, from any of the addresses the portal shows for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// Without the API's path or a slash at the end.
    base: String,
    /// The address was that of a Claude deployment.
    anthropic: bool,
}

impl Endpoint {
    /// Accepts the resource's address, the project's, or a deployment's
    /// *Target URI*.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("no endpoint".into());
        }
        let full = if text.contains("://") {
            text.to_string()
        } else {
            format!("https://{text}")
        };
        let url = Url::parse(&full).map_err(|e| format!("not a valid address: {e}"))?;
        let host = url.host_str().unwrap_or("");
        let secure = url.scheme() == "https" || (url.scheme() == "http" && is_loopback(host));
        if !secure {
            return Err("the endpoint must start with https://".into());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("the endpoint must not contain a user name or password".into());
        }
        if !host.contains('.') && !is_loopback(host) {
            return Err(format!(
                "enter the whole address, e.g. https://{host}.services.ai.azure.com"
            ));
        }
        let path = url.path();
        let cut = ["/openai", "/anthropic", "/api/projects", "/models"]
            .iter()
            .filter_map(|m| path.find(m))
            .min()
            .unwrap_or(path.len());
        Ok(Self {
            base: format!(
                "{}{}",
                url.origin().ascii_serialization(),
                path[..cut].trim_end_matches('/')
            ),
            anthropic: path.contains("/anthropic"),
        })
    }

    /// The credential store entry of this resource's key. It names the
    /// resource, so a key is never sent to another address.
    pub fn key_name(&self) -> String {
        format!("azure-foundry:{}", self.base)
    }

    fn url(&self, api: Api) -> String {
        match api {
            Api::Responses => format!("{}/openai/v1/responses", self.base),
            Api::Chat => format!("{}/openai/v1/chat/completions", self.base),
            Api::Messages => {
                // Claude is served on this one of the resource's host names.
                let base = self
                    .base
                    .replace(".openai.azure.com", ".services.ai.azure.com")
                    .replace(".cognitiveservices.azure.com", ".services.ai.azure.com");
                format!("{base}/anthropic/v1/messages")
            }
        }
    }
}

fn is_loopback(host: &str) -> bool {
    matches!(host, "127.0.0.1" | "localhost" | "[::1]")
}

/// Which deployment to talk to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Deployment {
    pub endpoint: Endpoint,
    /// The deployment's name, which the APIs call the model.
    pub name: String,
}

impl Deployment {
    fn first_api(&self) -> Api {
        if self.endpoint.anthropic || self.name.to_ascii_lowercase().contains("claude") {
            Api::Messages
        } else {
            Api::Responses
        }
    }
}

/// A conversation so far, in memory only. Shared with the running turn.
pub type Chat = Arc<Mutex<History>>;

/// What the model is sent again with every request. Append-only: Claude's
/// thinking blocks are only valid in the conversation they came from, and
/// an unchanged beginning is cached.
#[derive(Default)]
pub struct History(Option<Started>);

struct Started {
    deployment: Deployment,
    api: Api,
    instructions: String,
    tools: Value,
    /// In the form of `api`.
    items: Vec<Value>,
    /// The deployment has answered: from then on nothing but `items`
    /// changes. Before that, `items` holds only questions, whose form is the
    /// same in every API.
    answered: bool,
}

/// Everything needed to run one turn.
pub struct Request {
    /// Used for the conversation's first answer; it then stays as it is.
    pub deployment: Deployment,
    pub api_key: String,
    pub instructions: String,
    pub prompt: String,
    pub chat: Chat,
    /// sqail-service, for the tools.
    pub service: ServiceProfile,
    pub token: String,
    pub connection: Uuid,
    pub max_rows: u64,
    pub limits: Limits,
}

/// Run one turn, sending every event to `on_event`, until the model has
/// answered or `stop` fires.
pub async fn run(
    req: Request,
    mut on_event: impl FnMut(Event) + Send,
    mut stop: oneshot::Receiver<()>,
) -> Result<Outcome> {
    let connect = async {
        let identity = match (&req.service.client_cert, &req.service.client_key) {
            (Some(c), Some(k)) => Some(Identity::from_files(c, k)?),
            _ => None,
        };
        let target = Target {
            url: req.service.url.clone(),
            token: req.token.clone(),
            trust: match &req.service.fingerprint {
                Some(fp) => Trust::Pinned(fp.clone()),
                None => Trust::System,
            },
            identity,
        };
        ServiceBackend::connect(&target, req.connection).await
    };
    let backend = tokio::select! {
        b = connect => b.context("sqail's database tools did not start")?,
        _ = &mut stop => return Ok(Outcome::Stopped),
    };
    let result = tokio::select! {
        r = tokio::time::timeout(req.limits.total, converse(&req, &backend, &mut on_event)) => {
            match r {
                Ok(r) => r.map(|()| Outcome::Finished),
                Err(_) => Err(anyhow!(
                    "The model did not finish within {}, so sqail stopped it.",
                    minutes(req.limits.total)
                )),
            }
        }
        _ = &mut stop => Ok(Outcome::Stopped),
    };
    // Also ends a query that was still running.
    backend.close().await;
    result
}

async fn converse<B: Backend>(
    req: &Request,
    backend: &B,
    on_event: &mut (impl FnMut(Event) + Send),
) -> Result<()> {
    let http = Http::new(req)?;
    let mut history = req.chat.lock().await;
    // Nothing answered yet: take the settings as they are now.
    if !history.0.as_ref().is_some_and(|c| c.answered) {
        history.0 = Some(Started {
            api: req.deployment.first_api(),
            deployment: req.deployment.clone(),
            instructions: req.instructions.clone(),
            tools: mcp::tool_definitions(req.max_rows),
            items: history.0.take().map(|c| c.items).unwrap_or_default(),
            answered: false,
        });
    }
    // Changed in place, so a stopped turn keeps what is complete.
    let chat = history.0.as_mut().expect("set above");
    chat.items
        .push(json!({ "role": "user", "content": req.prompt }));
    let mut answer = match http.first(chat, on_event).await {
        Ok(a) => a,
        Err(e) => {
            // As if it was never asked, so asking again is no repetition.
            chat.items.pop();
            return Err(e);
        }
    };
    chat.answered = true;
    for _ in 0..MAX_ROUNDS {
        if answer.calls.is_empty() {
            let spoke = answer.spoke;
            chat.items.append(&mut answer.items);
            if let Some(why) = answer.cut_off {
                on_event(Event::Error(why));
            } else if !spoke {
                bail!("The model ended its turn without an answer.");
            }
            return Ok(());
        }
        for c in &answer.calls {
            on_event(Event::ToolUse {
                id: c.id.clone(),
                name: c.name.clone(),
                input: c.input.clone().unwrap_or(Value::Null),
            });
        }
        let results = join_all(answer.calls.iter().map(|c| async {
            match &c.input {
                Some(input) => mcp::run_tool(backend, req.max_rows, &c.name, input).await,
                None => ("the arguments are not a JSON object".to_string(), true),
            }
        }))
        .await;
        let mut outputs = Vec::new();
        for (c, (text, is_error)) in answer.calls.iter().zip(results) {
            outputs.push(tool_output(chat.api, &c.id, &text, is_error));
            on_event(Event::ToolResult {
                id: c.id.clone(),
                text,
                is_error,
            });
        }
        // Calls and results together: a call without a result is an error.
        chat.items.append(&mut answer.items);
        match chat.api {
            // One message with all of them.
            Api::Messages => chat
                .items
                .push(json!({ "role": "user", "content": outputs })),
            _ => chat.items.append(&mut outputs),
        }
        answer = http.ask(chat, on_event).await?;
    }
    bail!("The model called tools {MAX_ROUNDS} times without an answer, so sqail stopped it.")
}

fn tool_output(api: Api, id: &str, text: &str, is_error: bool) -> Value {
    let text = if text.trim().is_empty() {
        "(empty)"
    } else {
        text
    };
    // Only the Messages API has a field for it.
    let flagged = if is_error {
        format!("Error: {text}")
    } else {
        text.to_string()
    };
    match api {
        Api::Responses => json!({
            "type": "function_call_output", "call_id": id, "output": flagged
        }),
        Api::Chat => json!({ "role": "tool", "tool_call_id": id, "content": flagged }),
        Api::Messages => json!({
            "type": "tool_result", "tool_use_id": id, "content": text, "is_error": is_error
        }),
    }
}

fn body(chat: &Started) -> Value {
    let tools = chat.tools.as_array().into_iter().flatten();
    let model = &chat.deployment.name;
    match chat.api {
        Api::Responses => json!({
            "model": model,
            "instructions": chat.instructions,
            "input": chat.items,
            "tools": tools.map(|t| json!({
                "type": "function",
                "name": t["name"],
                "description": t["description"],
                "parameters": t["inputSchema"],
                "strict": false,
            })).collect::<Vec<_>>(),
            // The conversation stays here, not with the service.
            "store": false,
            "stream": true,
        }),
        Api::Chat => {
            let mut messages = vec![json!({ "role": "system", "content": chat.instructions })];
            messages.extend(chat.items.iter().cloned());
            json!({
                "model": model,
                "messages": messages,
                "tools": tools.map(|t| json!({
                    "type": "function",
                    "function": {
                        "name": t["name"],
                        "description": t["description"],
                        "parameters": t["inputSchema"],
                    },
                })).collect::<Vec<_>>(),
                "stream": true,
            })
        }
        Api::Messages => json!({
            "model": model,
            "max_tokens": MAX_TOKENS,
            "system": chat.instructions,
            "messages": chat.items,
            "tools": tools.map(|t| json!({
                "name": t["name"],
                "description": t["description"],
                "input_schema": t["inputSchema"],
            })).collect::<Vec<_>>(),
            // Tool results are read again with every request of the turn.
            "cache_control": { "type": "ephemeral" },
            "stream": true,
        }),
    }
}

struct Http {
    client: reqwest::Client,
    idle: Duration,
}

/// A refused request.
#[derive(Debug)]
struct Refused {
    status: u16,
    code: String,
    message: String,
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Azure Foundry answered {}: {}",
            self.status, self.message
        )?;
        f.write_str(match self.status {
            401 | 403 => {
                "\nCheck the API key in Settings → AI assistant: it must be a key of this resource."
            }
            404 => {
                "\nCheck the endpoint and the deployment name in Settings → AI assistant. For a \
                 Claude deployment with a name of its own, use its Target URI as the endpoint."
            }
            429 => {
                "\nThe deployment's rate limit is reached. Try again later, or raise it in Azure."
            }
            _ => "",
        })
    }
}

impl std::error::Error for Refused {}

impl Refused {
    /// Whether another API of the resource may know the deployment.
    fn is_wrong_api(&self) -> bool {
        let text = format!("{} {}", self.code, self.message).to_lowercase();
        match self.status {
            404 => self.code != "DeploymentNotFound",
            400 => [
                "not support",
                "unsupported",
                "unknown_model",
                "unknown model",
            ]
            .iter()
            .any(|m| text.contains(m)),
            _ => false,
        }
    }
}

impl Http {
    fn new(req: &Request) -> Result<Self> {
        let mut key = HeaderValue::from_str(req.api_key.trim())
            .map_err(|_| anyhow!("The API key contains characters a key can't have."))?;
        key.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert("api-key", key);
        headers.insert("anthropic-version", HeaderValue::from_static("2026-10-21"));
        let mut builder = reqwest::Client::builder()
            .user_agent(concat!("sqail/", env!("CARGO_PKG_VERSION")))
            .default_headers(headers)
            // A redirect would take the key to another address.
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(20));
        if req.deployment.endpoint.base.starts_with("http://") {
            builder = builder.no_proxy();
        }
        Ok(Self {
            client: builder.build().context("setting up the HTTPS client")?,
            idle: req.limits.idle,
        })
    }

    /// The first request of a turn. In a new conversation it also finds out
    /// which API the deployment has.
    async fn first(
        &self,
        chat: &mut Started,
        on_event: &mut (impl FnMut(Event) + Send),
    ) -> Result<Answer> {
        let error = match self.ask(chat, on_event).await {
            Ok(a) => return Ok(a),
            Err(e) => e,
        };
        let wrong_api = error
            .downcast_ref::<Refused>()
            .is_some_and(Refused::is_wrong_api);
        if chat.answered || chat.api != Api::Responses || !wrong_api {
            return Err(error);
        }
        chat.api = Api::Chat;
        self.ask(chat, on_event).await.map_err(|second| {
            anyhow!("{second:#}\nThe Responses API was tried first and refused too: {error:#}")
        })
    }

    async fn ask(
        &self,
        chat: &Started,
        on_event: &mut (impl FnMut(Event) + Send),
    ) -> Result<Answer> {
        let res = self
            .send(&chat.deployment.endpoint.url(chat.api), &body(chat))
            .await?;
        let mut reader = Reader::new(chat.api);
        let mut sse = Sse::default();
        let mut bytes = res.bytes_stream();
        while !reader.done {
            let chunk = tokio::time::timeout(self.idle, bytes.next())
                .await
                .map_err(|_| {
                    anyhow!(
                        "The model sent nothing for {}, so sqail stopped it.",
                        minutes(self.idle)
                    )
                })?;
            let Some(chunk) = chunk else { break };
            let chunk = chunk.context("reading the model's answer")?;
            for data in sse.feed(&chunk) {
                if data == "[DONE]" {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&data) else {
                    continue;
                };
                if let Some(text) = reader.event(&v)? {
                    on_event(Event::TextDelta(text));
                }
            }
        }
        reader.finish()
    }

    async fn send(&self, url: &str, body: &Value) -> Result<reqwest::Response> {
        let mut attempt = 0;
        loop {
            let sent = self.client.post(url).json(body).send();
            let res = tokio::time::timeout(self.idle, sent)
                .await
                .map_err(|_| {
                    anyhow!(
                        "Azure Foundry did not answer within {}.",
                        minutes(self.idle)
                    )
                })?
                .context("calling Azure Foundry")?;
            let status = res.status();
            if status.is_success() {
                return Ok(res);
            }
            let wait = res
                .headers()
                .get(RETRY_AFTER)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse().ok())
                .map_or(Duration::from_secs(2 << attempt), Duration::from_secs);
            let busy = status.as_u16() == 429 || status.is_server_error();
            if busy && attempt < RETRIES && wait <= MAX_WAIT {
                attempt += 1;
                tokio::time::sleep(wait).await;
                continue;
            }
            if status.is_redirection() {
                bail!(
                    "The endpoint answered with a redirect ({status}), which sqail does not \
                     follow. Check the endpoint in Settings → AI assistant."
                );
            }
            let text = res.text().await.unwrap_or_default();
            return Err(refused(status.as_u16(), &text).into());
        }
    }
}

fn refused(status: u16, text: &str) -> Refused {
    let v: Value = serde_json::from_str(text).unwrap_or(Value::Null);
    let e = if v["error"].is_object() {
        &v["error"]
    } else {
        &v
    };
    let field = |k: &str| e[k].as_str().filter(|s| !s.is_empty()).map(String::from);
    let message = field("message").unwrap_or_else(|| match text.trim() {
        "" => "no reason given".into(),
        t => super::cut(t, ERROR_CHARS),
    });
    Refused {
        status,
        code: field("code").or_else(|| field("type")).unwrap_or_default(),
        message,
    }
}

/// Server-sent events: the `data` of each. The event names are also in it.
#[derive(Default)]
struct Sse {
    line: Vec<u8>,
    data: Vec<String>,
}

impl Sse {
    fn feed(&mut self, bytes: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        for &b in bytes {
            if b != b'\n' {
                self.line.push(b);
                continue;
            }
            // Whole lines only, so no character is cut in two.
            let line = String::from_utf8_lossy(&self.line).into_owned();
            self.line.clear();
            let line = line.trim_end_matches('\r');
            if line.is_empty() {
                if !self.data.is_empty() {
                    out.push(std::mem::take(&mut self.data).join("\n"));
                }
            } else if let Some(d) = line.strip_prefix("data:") {
                self.data.push(d.strip_prefix(' ').unwrap_or(d).to_string());
            }
        }
        out
    }
}

#[derive(Debug, PartialEq)]
struct Call {
    id: String,
    name: String,
    /// `None` when the model's arguments are not a JSON object.
    input: Option<Value>,
}

impl Call {
    fn new(id: &str, name: &str, arguments: &str) -> Self {
        let input = match arguments.trim() {
            "" => Some(json!({})),
            a => serde_json::from_str(a).ok().filter(Value::is_object),
        };
        Self {
            id: id.into(),
            name: name.into(),
            input,
        }
    }
}

/// One whole response of the model.
#[derive(Debug, Default)]
struct Answer {
    /// What goes into the history.
    items: Vec<Value>,
    calls: Vec<Call>,
    /// It contains text.
    spoke: bool,
    /// Why the answer is not complete.
    cut_off: Option<String>,
}

/// Puts a streamed response together again.
struct Reader {
    api: Api,
    /// Responses: output items. Messages: content blocks.
    items: Vec<Value>,
    /// Chat: the text. Messages: the current tool call's arguments.
    buffer: String,
    /// Chat: id, name and arguments of each tool call.
    calls: Vec<(String, String, String)>,
    spoke: bool,
    /// Another text starts: a paragraph of its own.
    new_text: bool,
    /// Why the model stopped; the response is complete once this is known.
    stop: Option<String>,
    detail: Option<String>,
    done: bool,
}

impl Reader {
    fn new(api: Api) -> Self {
        Self {
            api,
            items: Vec::new(),
            buffer: String::new(),
            calls: Vec::new(),
            spoke: false,
            new_text: false,
            stop: None,
            detail: None,
            done: false,
        }
    }

    /// Take in one event; returns text to show.
    fn event(&mut self, v: &Value) -> Result<Option<String>> {
        let kind = v["type"].as_str().unwrap_or("");
        if kind == "error" || v["error"].is_object() {
            let e = if v["error"].is_object() {
                &v["error"]
            } else {
                v
            };
            bail!(
                "The model stopped with an error: {}",
                e["message"].as_str().unwrap_or("no reason given")
            );
        }
        match self.api {
            Api::Responses => self.responses(kind, v),
            Api::Chat => Ok(self.chat(v)),
            Api::Messages => Ok(self.messages(kind, v)),
        }
    }

    fn text(&mut self, t: Option<&str>) -> Option<String> {
        let t = t.filter(|t| !t.is_empty())?;
        let gap = std::mem::take(&mut self.new_text) && self.spoke;
        self.spoke = true;
        Some(if gap {
            format!("\n\n{t}")
        } else {
            t.to_string()
        })
    }

    fn responses(&mut self, kind: &str, v: &Value) -> Result<Option<String>> {
        match kind {
            "response.output_item.added" if v["item"]["type"] == "message" => self.new_text = true,
            "response.output_text.delta" | "response.refusal.delta" => {
                return Ok(self.text(v["delta"].as_str()));
            }
            "response.output_item.done" => self.items.push(v["item"].clone()),
            "response.completed" | "response.incomplete" => {
                let r = &v["response"];
                self.stop = Some(
                    r["incomplete_details"]["reason"]
                        .as_str()
                        .unwrap_or("completed")
                        .into(),
                );
                self.done = true;
            }
            "response.failed" => bail!(
                "The model stopped with an error: {}",
                v["response"]["error"]["message"]
                    .as_str()
                    .unwrap_or("no reason given")
            ),
            _ => {}
        }
        Ok(None)
    }

    fn chat(&mut self, v: &Value) -> Option<String> {
        // Azure's first chunk has no choices, only content filter results.
        let choice = v["choices"].get(0)?;
        if let Some(r) = choice["finish_reason"].as_str() {
            self.stop = Some(r.into());
        }
        let delta = &choice["delta"];
        for c in delta["tool_calls"].as_array().into_iter().flatten() {
            let s = |v: &Value| v.as_str().unwrap_or("").to_string();
            let id = s(&c["id"]);
            // Some models leave out the index: then a new id is a new call.
            let i = match c["index"].as_u64() {
                Some(i) => i as usize,
                None if self
                    .calls
                    .last()
                    .is_none_or(|l| !id.is_empty() && l.0 != id) =>
                {
                    self.calls.len()
                }
                None => self.calls.len() - 1,
            };
            if i >= self.calls.len() {
                self.calls.push(Default::default());
            }
            let Some(call) = self.calls.get_mut(i) else {
                continue;
            };
            if !id.is_empty() {
                call.0 = id;
            }
            if call.1.is_empty() {
                call.1 = s(&c["function"]["name"]);
            }
            call.2.push_str(&s(&c["function"]["arguments"]));
        }
        let text = self.text(delta["content"].as_str())?;
        self.buffer.push_str(&text);
        Some(text)
    }

    fn messages(&mut self, kind: &str, v: &Value) -> Option<String> {
        fn append(block: &mut Value, key: &str, more: &Value) {
            let old = block[key].as_str().unwrap_or("");
            block[key] = format!("{old}{}", more.as_str().unwrap_or("")).into();
        }
        match kind {
            "content_block_start" => {
                self.items.push(v["content_block"].clone());
                self.buffer.clear();
                self.new_text = v["content_block"]["type"] == "text";
            }
            "content_block_delta" => {
                let d = &v["delta"];
                let block = self.items.last_mut()?;
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        append(block, "text", &d["text"]);
                        return self.text(d["text"].as_str());
                    }
                    "thinking_delta" => append(block, "thinking", &d["thinking"]),
                    "signature_delta" => append(block, "signature", &d["signature"]),
                    "input_json_delta" => {
                        self.buffer
                            .push_str(d["partial_json"].as_str().unwrap_or(""));
                    }
                    _ => {}
                }
            }
            "content_block_stop" => {
                let block = self.items.last_mut()?;
                if block["type"] == "tool_use" {
                    let s = |k: &str| block[k].as_str().unwrap_or("").to_string();
                    let call = (s("id"), s("name"), std::mem::take(&mut self.buffer));
                    // The API wants an object back, whatever the model wrote.
                    block["input"] = Call::new("", "", &call.2).input.unwrap_or(json!({}));
                    self.calls.push(call);
                }
            }
            "message_delta" => {
                if let Some(r) = v["delta"]["stop_reason"].as_str() {
                    self.stop = Some(r.into());
                    self.detail = v["delta"]["stop_details"]["explanation"]
                        .as_str()
                        .map(String::from);
                }
            }
            "message_stop" => self.done = true,
            _ => {}
        }
        None
    }

    fn finish(self) -> Result<Answer> {
        let Some(stop) = self.stop else {
            bail!("The connection closed before the model's answer was complete.");
        };
        let mut cut_off = match stop.as_str() {
            "length" | "max_tokens" | "max_output_tokens" => {
                Some("The answer was cut off: it reached the longest the model may write.".into())
            }
            "content_filter" => Some(
                "Azure's content filter stopped the answer. It can be set per deployment.".into(),
            ),
            "refusal" => Some("The model declined to answer.".to_string()),
            "model_context_window_exceeded" => {
                Some("The conversation is too long for the model. Start a new chat.".into())
            }
            _ => None,
        };
        if let (Some(why), Some(d)) = (&mut cut_off, &self.detail) {
            why.push_str(&format!("\n{d}"));
        }
        let mut answer = Answer {
            spoke: self.spoke,
            cut_off,
            ..Default::default()
        };
        if answer.cut_off.is_some() {
            // Half a tool call must not run, and an incomplete response must
            // not be sent back; keep what was said.
            return Ok(answer);
        }
        match self.api {
            Api::Responses => {
                let s = |v: &Value| v.as_str().unwrap_or("").to_string();
                answer.calls = self
                    .items
                    .iter()
                    .filter(|i| i["type"] == "function_call")
                    .map(|i| Call::new(&s(&i["call_id"]), &s(&i["name"]), &s(&i["arguments"])))
                    .collect();
                // Reasoning can only be sent back in its encrypted form.
                answer.items = self
                    .items
                    .into_iter()
                    .filter(|i| i["type"] != "reasoning" || i["encrypted_content"].is_string())
                    .collect();
            }
            Api::Chat => {
                let mut message = json!({ "role": "assistant", "content": self.buffer });
                if !self.calls.is_empty() {
                    if self.buffer.is_empty() {
                        message["content"] = Value::Null;
                    }
                    message["tool_calls"] = self
                        .calls
                        .iter()
                        .map(|(id, name, arguments)| {
                            let arguments = match arguments.trim() {
                                "" => "{}",
                                a => a,
                            };
                            json!({
                                "id": id, "type": "function",
                                "function": { "name": name, "arguments": arguments },
                            })
                        })
                        .collect();
                }
                answer.items.push(message);
            }
            Api::Messages => {
                let content: Vec<Value> = self
                    .items
                    .into_iter()
                    .filter(|b| b["type"] != "text" || b["text"] != "")
                    .collect();
                if !content.is_empty() {
                    answer
                        .items
                        .push(json!({ "role": "assistant", "content": content }));
                }
            }
        }
        if self.api != Api::Responses {
            answer.calls = self
                .calls
                .iter()
                .map(|(id, name, a)| Call::new(id, name, a))
                .collect();
        }
        Ok(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base(text: &str) -> String {
        Endpoint::parse(text).unwrap().base
    }

    #[test]
    fn every_address_the_portal_shows_is_the_same_resource() {
        for t in [
            "https://res.services.ai.azure.com",
            " res.services.ai.azure.com/ ",
            "https://res.services.ai.azure.com/api/projects/my-project",
            "https://res.services.ai.azure.com/openai/v1/",
            "https://res.services.ai.azure.com/openai/v1/responses",
            "https://res.services.ai.azure.com/anthropic/v1/messages",
            "https://res.services.ai.azure.com/models/chat/completions?api-version=2024-05-01-preview",
        ] {
            assert_eq!(base(t), "https://res.services.ai.azure.com", "{t}");
        }
        assert_eq!(
            base(
                "https://res.openai.azure.com/openai/deployments/gpt/chat/completions?api-version=1"
            ),
            "https://res.openai.azure.com"
        );
        // Behind a gateway with a path.
        assert_eq!(
            base("https://gw.example.com/ai/openai/v1"),
            "https://gw.example.com/ai"
        );
    }

    #[test]
    fn the_key_only_goes_over_https() {
        for bad in [
            "",
            "http://res.services.ai.azure.com",
            "res",
            "https://me:pw@res.services.ai.azure.com",
            "ftp://127.0.0.1",
        ] {
            assert!(Endpoint::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(base("http://127.0.0.1:8080/"), "http://127.0.0.1:8080");
        // Another address is another key.
        assert_ne!(
            Endpoint::parse("a.services.ai.azure.com")
                .unwrap()
                .key_name(),
            Endpoint::parse("b.services.ai.azure.com")
                .unwrap()
                .key_name()
        );
    }

    #[test]
    fn claude_deployments_use_the_messages_api() {
        let d = |endpoint: &str, name: &str| Deployment {
            endpoint: Endpoint::parse(endpoint).unwrap(),
            name: name.into(),
        };
        let claude = d("res.openai.azure.com", "claude-sonnet-5-6");
        assert_eq!(claude.first_api(), Api::Messages);
        assert_eq!(
            claude.endpoint.url(Api::Messages),
            "https://res.services.ai.azure.com/anthropic/v1/messages"
        );
        let named = d("https://r.services.ai.azure.com/anthropic/v1/messages", "x");
        assert_eq!(named.first_api(), Api::Messages);
        assert_eq!(d("r.openai.azure.com", "gpt").first_api(), Api::Responses);
    }

    #[test]
    fn events_survive_any_chunking() {
        let text = "event: a\r\ndata: {\"x\":\"é\"}\r\n\r\n: ping\n\ndata: 1\ndata: 2\n\n";
        for size in 1..text.len() {
            let mut sse = Sse::default();
            let got: Vec<String> = text
                .as_bytes()
                .chunks(size)
                .flat_map(|c| sse.feed(c))
                .collect();
            assert_eq!(got, ["{\"x\":\"é\"}", "1\n2"], "chunks of {size}");
        }
    }

    fn read(api: Api, events: &[Value]) -> (String, Result<Answer>) {
        let mut r = Reader::new(api);
        let mut shown = String::new();
        for e in events {
            match r.event(e) {
                Ok(t) => shown.push_str(&t.unwrap_or_default()),
                Err(e) => return (shown, Err(e)),
            }
        }
        (shown, r.finish())
    }

    #[test]
    fn chat_completions_with_parallel_calls() {
        let (shown, answer) = read(
            Api::Chat,
            &[
                json!({"choices": [], "prompt_filter_results": []}),
                json!({"choices": [{"delta": {"role": "assistant", "content": "Let me look."}}]}),
                json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "run_query", "arguments": "{\"sql\":"}}]}}]}),
                json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "\"SELECT 1\"}"}}]}}]}),
                json!({"choices": [{"delta": {"tool_calls": [{"index": 1, "id": "b", "function": {"name": "list_schemas", "arguments": ""}}]}}]}),
                json!({"choices": [{"delta": {}, "finish_reason": "tool_calls"}]}),
            ],
        );
        let answer = answer.unwrap();
        assert_eq!(shown, "Let me look.");
        assert_eq!(
            answer.calls,
            [
                Call::new("a", "run_query", r#"{"sql":"SELECT 1"}"#),
                Call::new("b", "list_schemas", "{}"),
            ]
        );
        assert_eq!(answer.items[0]["tool_calls"][1]["id"], "b");
        assert_eq!(
            answer.items[0]["tool_calls"][1]["function"]["arguments"],
            "{}"
        );
    }

    #[test]
    fn messages_blocks_are_rebuilt_unchanged() {
        let (shown, answer) = read(
            Api::Messages,
            &[
                json!({"type": "message_start", "message": {"id": "m"}}),
                json!({"type": "content_block_start", "index": 0, "content_block": {"type": "thinking", "thinking": "", "signature": ""}}),
                json!({"type": "content_block_delta", "index": 0, "delta": {"type": "signature_delta", "signature": "sig"}}),
                json!({"type": "content_block_stop", "index": 0}),
                json!({"type": "content_block_start", "index": 1, "content_block": {"type": "text", "text": ""}}),
                json!({"type": "content_block_delta", "index": 1, "delta": {"type": "text_delta", "text": "Hi"}}),
                json!({"type": "content_block_stop", "index": 1}),
                json!({"type": "content_block_start", "index": 2, "content_block": {"type": "tool_use", "id": "t", "name": "run_query", "input": {}}}),
                json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "{\"sql\": \"SEL"}}),
                json!({"type": "content_block_delta", "index": 2, "delta": {"type": "input_json_delta", "partial_json": "ECT 1\"}"}}),
                json!({"type": "content_block_stop", "index": 2}),
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"}}),
                json!({"type": "message_stop"}),
            ],
        );
        let answer = answer.unwrap();
        assert_eq!(shown, "Hi");
        assert_eq!(
            answer.items,
            [json!({"role": "assistant", "content": [
                {"type": "thinking", "thinking": "", "signature": "sig"},
                {"type": "text", "text": "Hi"},
                {"type": "tool_use", "id": "t", "name": "run_query", "input": {"sql": "SELECT 1"}},
            ]})]
        );
        assert_eq!(answer.calls.len(), 1);
    }

    #[test]
    fn a_cut_off_answer_runs_no_tools() {
        let call = json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "a", "function": {"name": "run_query", "arguments": "{}"}}]}}]});
        let (_, answer) = read(
            Api::Chat,
            &[
                call.clone(),
                json!({"choices": [{"delta": {}, "finish_reason": "length"}]}),
            ],
        );
        let answer = answer.unwrap();
        assert!(answer.calls.is_empty() && answer.items.is_empty());
        assert!(answer.cut_off.unwrap().contains("cut off"));
        // The connection dropped.
        let (_, answer) = read(Api::Chat, &[call]);
        assert!(answer.unwrap_err().to_string().contains("closed"));
        let (_, answer) = read(
            Api::Responses,
            &[json!({"type": "response.failed", "response": {"error": {"message": "boom"}}})],
        );
        assert!(answer.unwrap_err().to_string().contains("boom"));
    }

    #[test]
    fn refusals_say_what_to_check() {
        let r = refused(
            401,
            r#"{"error":{"code":"401","message":"Access denied due to invalid subscription key"}}"#,
        );
        let text = r.to_string();
        assert!(text.contains("invalid subscription key") && text.contains("Check the API key"));
        assert!(!r.is_wrong_api());
        let wrong = |status, body: &str| refused(status, body).is_wrong_api();
        assert!(wrong(400, r#"{"error":{"message":"Model not supported"}}"#));
        assert!(wrong(404, "Resource not found"));
        assert!(!wrong(
            404,
            r#"{"error":{"code":"DeploymentNotFound","message":"no"}}"#
        ));
        assert!(!wrong(400, r#"{"error":{"message":"Invalid schema"}}"#));
    }
}
