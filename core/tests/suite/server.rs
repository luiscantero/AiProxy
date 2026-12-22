//! The HTTP surface, driven over real connections.

use std::sync::{Arc, Mutex};

use aiproxy_core::auth::{AuthState, ModelInfo, ProviderRef, TokenStore};
use aiproxy_core::models::replacement::ProviderSelection;
use aiproxy_core::options::{AiProxyOptions, OpenAiCompatibleOptions};
use aiproxy_core::server::{self, App, Occupant, Server, StartError};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};

use crate::support::{MemoryStore, strings};

#[derive(Default)]
struct UpstreamState {
    /// `None` means the model list is unavailable.
    models: Option<Vec<String>>,
    refused: Option<String>,
    requests: Vec<Value>,
}

#[derive(Clone)]
pub struct FakeUpstream(Arc<Mutex<UpstreamState>>);

impl FakeUpstream {
    pub fn offer(&self, models: &[&str]) {
        self.0.lock().unwrap().models = Some(strings(models));
    }
    pub fn go_down(&self) {
        self.0.lock().unwrap().models = None;
    }
    pub fn refuse(&self, model: &str) {
        self.0.lock().unwrap().refused = Some(model.into());
    }
    pub fn take_requests(&self) -> Vec<Value> {
        std::mem::take(&mut self.0.lock().unwrap().requests)
    }
    pub fn take_requested(&self) -> Vec<String> {
        self.take_requests().iter().map(|r| r["model"].as_str().unwrap().to_string()).collect()
    }

    async fn start(models: &[&str]) -> (Self, String) {
        let upstream = Self(Arc::default());
        upstream.offer(models);
        let router = Router::new()
            .route("/v1/models", get(list))
            .route("/v1/chat/completions", post(complete))
            .with_state(upstream.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/v1", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, router).await });
        (upstream, url)
    }
}

async fn list(State(upstream): State<FakeUpstream>, headers: HeaderMap) -> Response {
    if headers["authorization"] != "Bearer key" {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match &upstream.0.lock().unwrap().models {
        Some(models) => {
            Json(json!({ "data": models.iter().map(|id| json!({ "id": id })).collect::<Vec<_>>() })).into_response()
        }
        None => StatusCode::BAD_GATEWAY.into_response(),
    }
}

async fn complete(State(upstream): State<FakeUpstream>, Json(request): Json<Value>) -> Response {
    let mut state = upstream.0.lock().unwrap();
    let model = request["model"].as_str().unwrap().to_string();
    let streaming = request["stream"] == true;
    state.requests.push(request);
    let known = state.models.as_ref().is_some_and(|m| m.contains(&model));
    if !known || state.refused.as_ref() == Some(&model) {
        let error = json!({ "error": { "code": "model_not_found", "message": "gone" } });
        return (StatusCode::NOT_FOUND, Json(error)).into_response();
    }
    if !streaming {
        let message = json!({ "role": "assistant", "content": format!("answer from {model}") });
        return Json(json!({
            "choices": [{ "message": message, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 3, "completion_tokens": 4 }
        }))
        .into_response();
    }
    let call = |delta: Value| json!({ "choices": [{ "delta": { "tool_calls": [delta] } }] });
    let frames = [
        json!({ "choices": [{ "delta": { "role": "assistant" } }] }),
        json!({ "choices": [{ "delta": { "content": "Grüße " } }] }),
        json!({ "choices": [{ "delta": { "content": model } }] }),
        call(json!({ "index": 0, "id": "call_1", "function": { "name": "ls", "arguments": "{\"a\":" } })),
        call(json!({ "index": 0, "function": { "arguments": "1}" } })),
        json!({ "choices": [{ "delta": {}, "finish_reason": "tool_calls" }] }),
        json!({ "choices": [], "usage": { "prompt_tokens": 3, "completion_tokens": 4 } }),
    ];
    let mut body: String = frames.iter().map(|f| format!("data: {f}\r\n\r\n")).collect();
    body.push_str(": comment\n\ndata: [DONE]\n\n");
    ([("content-type", "text/event-stream")], body).into_response()
}

/// A running proxy with one provider, "fake", whose given models are selected.
pub struct Proxy {
    pub app: Arc<App>,
    pub upstream: FakeUpstream,
    pub url: String,
    _server: Server,
}

impl Proxy {
    pub async fn start(selected: &[&str]) -> Self {
        let (upstream, base_url) = FakeUpstream::start(selected).await;
        let store = MemoryStore::default();
        store
            .save(&AuthState {
                provider: "fake".into(),
                api_key: Some("key".into()),
                selected_models: strings(selected),
                model_infos: selected.iter().map(|m| (m.to_string(), ModelInfo::default())).collect(),
                ..Default::default()
            })
            .unwrap();
        let options = AiProxyOptions {
            listen_url: "http://127.0.0.1:0".into(),
            open_ai_providers: vec![OpenAiCompatibleOptions { name: "fake".into(), base_url, ..Default::default() }],
            ..Default::default()
        };
        let app = App::with_store(options, Arc::new(store));
        app.prepare();
        let server = server::start(app.clone()).await.unwrap();
        let url = format!("http://{}", server.addresses()[0]);
        Self { app, upstream, url, _server: server }
    }

    pub fn provider(&self) -> ProviderRef {
        self.app.providers().into_iter().find(|p| p.name() == "fake").unwrap()
    }

    pub fn selected(&self) -> Vec<String> {
        self.provider().selected_models()
    }

    pub fn gears(&self) -> Vec<String> {
        self.app.options.read().gearbox.gears.iter().map(|g| g.model.clone()).collect()
    }

    pub async fn state(&self) -> ProviderSelection {
        self.app.replacements.state().await.providers.into_iter().find(|p| p.name == "fake").unwrap()
    }

    pub async fn try_chat(&self, model: &str) -> (u16, Value) {
        self.post("/v1/chat/completions", json!({ "model": model, "messages": [{ "role": "user", "content": "hi" }] }))
            .await
    }

    pub async fn chat(&self, model: &str) -> String {
        let (status, body) = self.try_chat(model).await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["model"], model, "the client sees the id it asked for");
        body["choices"][0]["message"]["content"].as_str().unwrap().into()
    }

    pub async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let response = reqwest::Client::new().post(format!("{}{path}", self.url)).json(&body).send().await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap())
    }

    pub async fn get(&self, path: &str) -> (u16, Value) {
        let response = reqwest::get(format!("{}{path}", self.url)).await.unwrap();
        (response.status().as_u16(), response.json().await.unwrap_or_default())
    }

    async fn stream(&self, path: &str, body: Value) -> (String, String) {
        let response = reqwest::Client::new().post(format!("{}{path}", self.url)).json(&body).send().await.unwrap();
        let content_type = response.headers()["content-type"].to_str().unwrap().to_string();
        (content_type, response.text().await.unwrap())
    }
}

fn hello(model: &str) -> Value {
    json!({ "model": model, "stream": true, "messages": [{ "role": "user", "content": "hi" }] })
}

#[tokio::test]
async fn lists_models_on_both_surfaces() {
    let proxy = Proxy::start(&["claude-opus-5"]).await;
    assert_eq!(proxy.get("/v1/models").await.1["data"][0]["id"], "claude-opus-5");
    assert_eq!(proxy.get("/api/tags").await.1["models"][0]["model"], "claude-opus-5");
    assert!(proxy.get("/api/version").await.1["version"].is_string());

    let (status, shown) = proxy.post("/api/show", json!({ "model": "claude-opus-5" })).await;
    assert_eq!(status, 200);
    assert_eq!(shown["capabilities"], json!(["completion", "tools"]));
    assert_eq!(proxy.post("/api/show", json!({ "name": "nope" })).await.0, 404);
}

#[tokio::test]
async fn streams_openai_events() {
    let proxy = Proxy::start(&["claude-opus-5"]).await;
    let (content_type, body) = proxy.stream("/v1/chat/completions", hello("claude-opus-5")).await;
    assert_eq!(content_type, "text/event-stream");
    let frames: Vec<&str> =
        body.split("\n\n").filter(|f| !f.is_empty()).map(|f| f.strip_prefix("data: ").unwrap()).collect();
    assert_eq!(frames.last(), Some(&"[DONE]"));
    let parsed: Vec<Value> = frames[..frames.len() - 1].iter().map(|f| serde_json::from_str(f).unwrap()).collect();
    assert_eq!(parsed.len(), 6);
    assert_eq!(parsed[0]["choices"][0]["delta"], json!({ "content": "Grüße " }));
    assert_eq!(parsed[2]["choices"][0]["delta"]["tool_calls"][0]["id"], "call_1");
    assert_eq!(parsed[4]["choices"][0]["finish_reason"], "tool_calls");
    assert_eq!(parsed[5]["usage"], json!({ "prompt_tokens": 3, "completion_tokens": 4, "total_tokens": 7 }));
}

#[tokio::test]
async fn streams_ollama_lines_with_whole_tool_calls() {
    let proxy = Proxy::start(&["claude-opus-5"]).await;
    let (content_type, body) = proxy.stream("/api/chat", hello("claude-opus-5")).await;
    assert_eq!(content_type, "application/x-ndjson");
    let lines: Vec<Value> = body.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["message"], json!({ "role": "assistant", "content": "Grüße " }));
    assert_eq!(lines[2]["message"]["tool_calls"][0]["function"], json!({ "name": "ls", "arguments": { "a": 1 } }));
    assert_eq!(lines[3]["done"], true);
    assert_eq!(lines[3]["done_reason"], "tool_calls");
    assert_eq!((&lines[3]["prompt_eval_count"], &lines[3]["eval_count"]), (&json!(3), &json!(4)));
}

#[tokio::test]
async fn translates_ollama_options_for_the_upstream() {
    let proxy = Proxy::start(&["m"]).await;
    let (status, body) = proxy
        .post(
            "/api/chat",
            json!({
                "model": "m", "stream": false, "messages": [{ "role": "user", "content": "hi" }],
                "options": { "temperature": 0.7, "num_predict": 5, "stop": ["x"] }
            }),
        )
        .await;
    assert_eq!((status, &body["message"]["content"]), (200, &json!("answer from m")));
    assert_eq!(
        proxy.upstream.take_requests(),
        [json!({
            "model": "m", "messages": [{ "role": "user", "content": "hi" }], "stream": false,
            "temperature": 0.7, "max_tokens": 5, "stop": ["x"]
        })]
    );
}

#[tokio::test]
async fn explains_requests_it_cannot_serve() {
    let proxy = Proxy::start(&["m"]).await;
    let (status, body) = proxy.try_chat("unknown").await;
    assert_eq!((status, &body["error"]["type"]), (404, &json!("model_not_found")));
    assert_eq!(proxy.post("/v1/chat/completions", json!({ "messages": [] })).await.0, 400);
    assert_eq!(proxy.post("/api/chat", json!({ "messages": [] })).await.0, 400);
}

#[tokio::test]
async fn shifts_gears_over_http() {
    let proxy = Proxy::start(&["claude-opus-5", "claude-sonnet-5"]).await;
    let (_, state) = proxy.get("/gearbox/state").await;
    assert_eq!((&state["enabled"], &state["selected"]), (&json!(true), &json!("N")));
    assert_eq!(state["gears"][1], json!({ "position": "2", "label": "Sonnet", "model": "claude-sonnet-5" }));

    assert_eq!(proxy.post("/gearbox/shift", json!({ "position": "2" })).await.1["selected"], "2");
    let answer = proxy.try_chat("claude-opus-5").await.1;
    assert_eq!(answer["choices"][0]["message"]["content"], "answer from claude-sonnet-5");
    assert_eq!(proxy.post("/gearbox/shift", json!({ "position": "9" })).await.0, 404);
    assert_eq!(proxy.post("/gearbox/shift", json!({ "position": " " })).await.0, 400);
    assert_eq!(proxy.post("/gearbox/shift", json!({ "position": "n" })).await.1["selected"], "N");
}

#[tokio::test]
async fn changes_models_over_http() {
    let proxy = Proxy::start(&["a"]).await;
    proxy.upstream.offer(&["a", "b"]);
    let (status, state) = proxy.post("/models/refresh", json!({})).await;
    assert_eq!(status, 200);
    let copilot = &state["providers"][0];
    assert_eq!(
        (&copilot["name"], &copilot["connected"], &copilot["signIn"]),
        (&json!("copilot"), &json!(false), &json!("deviceCode"))
    );

    let change = json!({ "provider": "fake", "model": "b", "selected": true });
    assert_eq!(proxy.post("/models/select", change).await.0, 200);
    assert_eq!(proxy.selected(), ["a", "b"]);

    let (status, error) =
        proxy.post("/models/select", json!({ "provider": "fake", "model": "c", "selected": true })).await;
    assert_eq!((status, &error["error"]), (400, &json!("The provider does not offer 'c'.")));
    assert_eq!(proxy.post("/models/select", json!({ "provider": "fake" })).await.0, 400);
}

#[tokio::test]
async fn connects_a_provider_while_the_proxy_runs() {
    let proxy = Proxy::start(&["a"]).await;
    proxy.provider().logout().unwrap();
    assert!(!proxy.state().await.connected);
    let provider = &proxy.app.compatible[0];

    assert!(provider.connect("wrong").await.unwrap_err().to_string().contains("401"));
    assert!(!proxy.state().await.connected);

    provider.connect("key").await.unwrap();
    let (_, state) = proxy.post("/models/refresh", json!({})).await;
    let fake = &state["providers"][1];
    assert_eq!((&fake["connected"], &fake["models"][0]["selected"]), (&json!(true), &json!(false)));

    let change = json!({ "provider": "fake", "model": "a", "selected": true });
    assert_eq!(proxy.post("/models/select", change).await.0, 200);
    assert_eq!(proxy.chat("a").await, "answer from a");
}

/// A web page can post plain text to localhost without asking; JSON needs permission it never gets.
#[tokio::test]
async fn control_routes_refuse_what_a_web_page_could_send() {
    let proxy = Proxy::start(&["a"]).await;
    for (path, body) in [("/models/refresh", "{}"), ("/gearbox/shift", r#"{"position":"1"}"#)] {
        let response = reqwest::Client::new().post(format!("{}{path}", proxy.url)).body(body).send().await.unwrap();
        assert_eq!(response.status(), 415);
    }
}

#[tokio::test]
async fn a_second_proxy_notices_the_first() {
    let first = Proxy::start(&["a"]).await;
    let options = AiProxyOptions { listen_url: first.url.clone(), ..Default::default() };
    let second = App::with_store(options, Arc::new(MemoryStore::default()));
    assert!(matches!(server::start(second).await, Err(StartError::AddressInUse(_))));
    assert_eq!(server::occupant(&first.url).await, Occupant::AiProxy);

    // Something else on the port, such as a real Ollama, is told apart.
    let (_, other) = FakeUpstream::start(&[]).await;
    assert_eq!(server::occupant(other.trim_end_matches("/v1")).await, Occupant::Other);
}

#[tokio::test]
async fn stopping_the_server_frees_the_port() {
    let Proxy { app, url, _server, .. } = Proxy::start(&["a"]).await;
    _server.stop().await;
    app.options.write().listen_url = url;
    server::start(app).await.unwrap();
}

#[test]
fn listens_where_the_url_says() {
    let addresses = |url| server::listen_addresses(url).map(|a| a.iter().map(|a| a.to_string()).collect::<Vec<_>>());
    assert_eq!(addresses("http://localhost:11434").unwrap(), ["127.0.0.1:11434", "[::1]:11434"]);
    assert_eq!(addresses("http://127.0.0.1:5000/").unwrap(), ["127.0.0.1:5000"]);
    assert_eq!(addresses("http://[::1]:5000").unwrap(), ["[::1]:5000"]);
    assert_eq!(addresses("http://*:80").unwrap(), ["0.0.0.0:80", "[::]:80"]);
    assert!(addresses("https://localhost:1").is_err());
    assert!(addresses("localhost").is_err());

    assert_eq!(server::client_url("http://0.0.0.0:80/"), "http://localhost:80");
    assert_eq!(server::client_url("http://localhost:11434"), "http://localhost:11434");
}
