//! Shared fakes for exercising the proxy without a network or stored credentials.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiproxy_core::auth::{AuthProvider, AuthState, ModelInfo, ModelInfos, ProviderRef, SignIn, TokenStore};
use aiproxy_core::error::ProxyError;
use aiproxy_core::pipeline::{ChatContext, ChatMiddleware, JsonObject, Next, Surface, Terminal};
use async_trait::async_trait;
use serde_json::{Value, json};

pub struct StubProvider {
    pub name: String,
    pub models: Vec<String>,
    pub infos: ModelInfos,
}

#[async_trait]
impl AuthProvider for StubProvider {
    fn name(&self) -> &str {
        &self.name
    }
    fn sign_in(&self) -> SignIn {
        SignIn::ApiKey
    }
    fn is_connected(&self) -> bool {
        true
    }
    fn selected_models(&self) -> Vec<String> {
        self.models.clone()
    }
    fn model_infos(&self) -> ModelInfos {
        self.infos.clone()
    }
    fn upstream_base_url(&self) -> Option<String> {
        None
    }
    async fn access_token(&self) -> Result<String, ProxyError> {
        Ok("token".into())
    }
}

/// A provider named after its first model.
pub fn stub(models: &[&str]) -> ProviderRef {
    named(models.first().copied().unwrap_or("stub"), models)
}

pub fn named(name: &str, models: &[&str]) -> ProviderRef {
    Arc::new(StubProvider { name: name.into(), models: strings(models), infos: ModelInfos::new() })
}

pub fn stub_with(infos: &[(&str, ModelInfo)], models: &[&str]) -> ProviderRef {
    Arc::new(StubProvider {
        name: models[0].into(),
        models: strings(models),
        infos: infos.iter().map(|(id, info)| (id.to_string(), info.clone())).collect(),
    })
}

pub fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| v.to_string()).collect()
}

pub fn object(value: Value) -> JsonObject {
    match value {
        Value::Object(map) => map,
        other => panic!("not an object: {other}"),
    }
}

pub fn request(role: &str, content: &str) -> JsonObject {
    object(json!({ "model": "gpt-4o", "messages": [{ "role": role, "content": content }] }))
}

pub fn context(model: &str, provider: ProviderRef, mut request: JsonObject) -> ChatContext {
    request.insert("model".into(), model.into());
    ChatContext::new(Surface::OpenAi, model.into(), false, request, provider)
}

/// Ends the pipeline with a closure instead of an upstream call.
pub struct Upstream<F>(pub F);

#[async_trait]
impl<F> Terminal for Upstream<F>
where
    F: Fn(&mut ChatContext) -> Result<(), ProxyError> + Send + Sync,
{
    async fn send(&self, context: &mut ChatContext) -> Result<(), ProxyError> {
        (self.0)(context)
    }
}

pub async fn invoke<F>(
    middleware: &dyn ChatMiddleware,
    context: &mut ChatContext,
    upstream: F,
) -> Result<(), ProxyError>
where
    F: Fn(&mut ChatContext) -> Result<(), ProxyError> + Send + Sync,
{
    middleware.invoke(context, Next::new(&[], &Upstream(upstream))).await
}

/// Runs one middleware and returns the request that reached the upstream.
pub async fn transform(middleware: &dyn ChatMiddleware, request: JsonObject) -> JsonObject {
    let sent = Mutex::new(None);
    let mut context = context("gpt-4o", stub(&["gpt-4o"]), request);
    invoke(middleware, &mut context, |c| {
        *sent.lock().unwrap() = Some(c.request.clone());
        Ok(())
    })
    .await
    .unwrap();
    sent.into_inner().unwrap().expect("the middleware must call next")
}

pub async fn transform_text(middleware: &dyn ChatMiddleware, role: &str, text: &str) -> String {
    let sent = transform(middleware, request(role, text)).await;
    sent["messages"][0]["content"].as_str().expect("content is still text").to_string()
}

/// Keeps auth state in memory instead of in an encrypted file.
#[derive(Default)]
pub struct MemoryStore(Mutex<HashMap<String, AuthState>>);

impl TokenStore for MemoryStore {
    fn load(&self, provider: &str) -> Result<Option<AuthState>, ProxyError> {
        Ok(self.0.lock().unwrap().get(provider).cloned())
    }
    fn save(&self, state: &AuthState) -> Result<(), ProxyError> {
        self.0.lock().unwrap().insert(state.provider.clone(), state.clone());
        Ok(())
    }
    fn delete(&self, provider: &str) -> Result<bool, ProxyError> {
        Ok(self.0.lock().unwrap().remove(provider).is_some())
    }
    fn path(&self, provider: &str) -> PathBuf {
        PathBuf::from(format!("memory/{provider}"))
    }
}
