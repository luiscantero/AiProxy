//! Routes that control the proxy: the gearbox and the model selection.

use std::sync::Arc;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, Request, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::App;
use crate::error::ProxyError;
use crate::models::replacement::SelectionState;
use crate::pipeline::middlewares::NEUTRAL;

/// A JSON body, required to be sent as such. A web page can post plain text to this machine
/// without asking, but JSON only with a permission this proxy never gives, so no page can change
/// settings behind the user's back.
pub struct Command<T>(T);

impl<T: DeserializeOwned, S: Send + Sync> FromRequest<S> for Command<T> {
    type Rejection = Response;

    async fn from_request(request: Request, state: &S) -> Result<Self, Response> {
        match Json::from_request(request, state).await {
            Ok(Json(body)) => Ok(Self(body)),
            Err(JsonRejection::MissingJsonContentType(_)) => {
                Err(error(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Send the request as application/json."))
            }
            Err(_) => Err(error(StatusCode::BAD_REQUEST, "Invalid or incomplete JSON body.")),
        }
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "error": message }))).into_response()
}

pub async fn models_state(State(app): State<Arc<App>>) -> Json<SelectionState> {
    Json(app.replacements.state().await)
}

#[derive(Deserialize)]
pub struct Refresh {}

#[derive(Deserialize)]
pub struct Select {
    provider: String,
    model: String,
    selected: bool,
}

#[derive(Deserialize)]
pub struct Replace {
    provider: String,
    from: String,
    to: String,
}

#[derive(Deserialize)]
pub struct Replaced {
    provider: String,
    from: String,
}

pub async fn refresh_models(State(app): State<Arc<App>>, _: Command<Refresh>) -> Response {
    app.replacements.refresh_all().await;
    changed(app, Ok(())).await
}

pub async fn select_model(State(app): State<Arc<App>>, Command(c): Command<Select>) -> Response {
    let result = app.replacements.select(&c.provider, &c.model, c.selected).await;
    changed(app, result).await
}

pub async fn replace_model(State(app): State<Arc<App>>, Command(c): Command<Replace>) -> Response {
    let result = app.replacements.replace(&c.provider, &c.from, &c.to).await;
    changed(app, result).await
}

pub async fn accept_replacement(State(app): State<Arc<App>>, Command(c): Command<Replaced>) -> Response {
    let result = app.replacements.accept(&c.provider, &c.from).await;
    changed(app, result).await
}

pub async fn forget_model(State(app): State<Arc<App>>, Command(c): Command<Replaced>) -> Response {
    let result = app.replacements.forget(&c.provider, &c.from).await;
    changed(app, result).await
}

/// Answers a change with the new state.
async fn changed(app: Arc<App>, result: Result<(), ProxyError>) -> Response {
    match result {
        Ok(()) => models_state(State(app)).await.into_response(),
        Err(ProxyError::Rejected(message)) => error(StatusCode::BAD_REQUEST, &message),
        Err(failure) => {
            log::error!("{failure}");
            error(StatusCode::INTERNAL_SERVER_ERROR, &failure.to_string())
        }
    }
}

pub async fn gearbox_page() -> Html<&'static str> {
    Html(include_str!("gearbox.html"))
}

pub async fn gearbox_state(State(app): State<Arc<App>>) -> Json<Value> {
    let gearbox = app.options.read().gearbox.clone();
    let gears = gearbox.gears.iter().map(|g| json!({ "position": g.position, "label": g.label, "model": g.model }));
    Json(json!({
        "enabled": gearbox.enabled,
        "selected": app.gearbox_state.selected(),
        "neutral": NEUTRAL,
        "gears": gears.collect::<Vec<_>>()
    }))
}

#[derive(Deserialize)]
pub struct Shift {
    position: String,
}

pub async fn shift(State(app): State<Arc<App>>, Command(Shift { position }): Command<Shift>) -> Response {
    let position = position.trim();
    if position.is_empty() {
        return error(StatusCode::BAD_REQUEST, "Missing 'position'.");
    }
    let gears = app.options.read().gearbox.gears.clone();
    if !position.eq_ignore_ascii_case(NEUTRAL) && !gears.iter().any(|g| g.position.eq_ignore_ascii_case(position)) {
        return error(StatusCode::NOT_FOUND, &format!("Unknown gear position '{position}'."));
    }
    app.gearbox_state.select(position);
    log::info!("Gearbox shifted; engaged gear: {}.", app.gearbox.describe_selection());
    gearbox_state(State(app)).await.into_response()
}
