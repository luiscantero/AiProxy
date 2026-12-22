//! Keeps the selected models alive when providers retire them, and changes the selection for the
//! desktop app.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use serde::Serialize;

use super::resolver::{ProviderModels, list_all};
use super::{priority, successor};
use crate::auth::{AuthProvider, AuthState, ModelCatalog, ModelInfos, ProviderRef, SignIn};
use crate::error::ProxyError;
use crate::options::{AiProxyOptions, SharedOptions};

/// How old a model list may be when a request has just failed. Short enough to notice a model
/// that vanished moments ago, long enough that a burst of failures reads the list once.
const FAILURE_LIST_AGE: Duration = Duration::from_secs(30);

type SelectionHandler = Box<dyn Fn(&[ProviderModels]) + Send + Sync>;

pub struct ReplacementService {
    options: SharedOptions,
    providers: Vec<ProviderRef>,
    lists: Mutex<HashMap<String, ModelList>>,
    /// Held while lists are read and selections change, so parallel requests agree.
    gate: tokio::sync::Mutex<()>,
    on_change: OnceLock<SelectionHandler>,
}

/// The last list read from a provider, plus the error if the latest attempt failed.
#[derive(Clone)]
struct ModelList {
    catalog: Option<Arc<ModelCatalog>>,
    error: Option<String>,
    read_at: Instant,
}

/// What the desktop app shows.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectionState {
    pub auto_replace: bool,
    pub providers: Vec<ProviderSelection>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderSelection {
    pub name: String,
    pub connected: bool,
    pub sign_in: SignIn,
    /// Why the model list could not be read.
    pub error: Option<String>,
    /// Everything on offer, plus selected models that are not.
    pub models: Vec<SelectableModel>,
    pub replacements: Vec<ModelReplacement>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectableModel {
    pub id: String,
    pub name: Option<String>,
    pub context_window: Option<u64>,
    pub selected: bool,
    /// Selected, but gone from the provider's list: the user has to decide.
    pub retired: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct ModelReplacement {
    pub from: String,
    pub to: String,
    /// The user has accepted it, so the desktop app no longer lists it.
    pub accepted: bool,
}

impl ReplacementService {
    pub fn new(options: SharedOptions, providers: Vec<ProviderRef>) -> Self {
        Self {
            options,
            providers,
            lists: Mutex::default(),
            gate: tokio::sync::Mutex::new(()),
            on_change: OnceLock::new(),
        }
    }

    /// Sets the handler called with the new selection whenever it changes.
    pub fn on_change(&self, handler: impl Fn(&[ProviderModels]) + Send + Sync + 'static) {
        let _ = self.on_change.set(Box::new(handler));
    }

    /// Reads the model list of every connected provider and replaces selected models that are gone.
    pub async fn refresh_all(&self) {
        let _guard = self.gate.lock().await;
        for provider in &self.providers {
            if let Err(error) = self.refresh(provider).await {
                log::warn!("Refreshing the models of {} failed: {error}", provider.name());
            }
        }
    }

    /// Called when the upstream rejected a model as unknown. Returns the model to use instead, or
    /// `None` when the model is still listed (so it was refused, not retired) or its line ended.
    pub async fn replace_retired(&self, provider: &ProviderRef, model: &str) -> Result<Option<String>, ProxyError> {
        let _guard = self.gate.lock().await;
        // A parallel request may have replaced it while this one was waiting.
        if let Some(known) = find(&**provider, model) {
            return Ok(Some(known));
        }
        let Some(catalog) = self.list(provider, FAILURE_LIST_AGE).await.catalog else { return Ok(None) };
        if catalog.models.contains_key(model) {
            log::warn!(
                "{} rejected model {model} but still lists it, so it was not replaced. \
                 Your plan or organization may not allow it.",
                provider.name()
            );
            return Ok(None);
        }
        let Some(successor) = find_successor(provider, model, &catalog) else { return Ok(None) };
        self.save(provider, &catalog, &[(model.into(), successor.clone())])?;
        Ok(Some(successor))
    }

    /// Points model ids in the configuration at the replacements made in earlier runs, so they are
    /// not reported as unknown at startup.
    pub fn apply_saved(&self) {
        for provider in &self.providers {
            for (from, to) in provider.replacements() {
                self.apply_to_configuration(provider, &from, &to);
            }
        }
    }

    pub async fn state(&self) -> SelectionState {
        let mut providers = Vec::new();
        for provider in &self.providers {
            providers.push(self.describe(provider).await);
        }
        SelectionState { auto_replace: self.options.read().model_replacement.enabled, providers }
    }

    async fn describe(&self, provider: &ProviderRef) -> ProviderSelection {
        let connected = provider.is_connected();
        let selected = provider.selected_models();
        let list = if connected { Some(self.known_list(provider).await) } else { None };
        let (catalog, error) = list.map(|l| (l.catalog, l.error)).unwrap_or_default();
        let known = provider.model_infos();
        let available = catalog.as_ref().map(|c| &c.models);

        let mut ids = selected.clone();
        ids.extend(available.into_iter().flat_map(|a| a.keys()).filter(|id| !selected.contains(id)).cloned());
        let models = ids.into_iter().map(|id| {
            let info = available.and_then(|a| a.get(&id)).or_else(|| known.get(&id));
            SelectableModel {
                name: info.and_then(|i| i.name.clone()),
                context_window: info.and_then(|i| i.max_context_window_tokens),
                selected: selected.contains(&id),
                retired: catalog.as_ref().is_some_and(|c| is_retired(&id, &known, c)),
                id,
            }
        });
        let accepted = provider.accepted_replacements();
        let replacements = prune(&provider.replacements(), &selected).into_iter();
        let replacements =
            replacements.map(|(from, to)| ModelReplacement { accepted: accepted.contains(&from), from, to });
        ProviderSelection {
            name: provider.name().into(),
            connected,
            sign_in: provider.sign_in(),
            error,
            models: models.collect(),
            replacements: replacements.collect(),
        }
    }

    /// Adds a model to the selection or removes it.
    pub async fn select(&self, provider: &str, model: &str, selected: bool) -> Result<(), ProxyError> {
        self.change(provider, |state, catalog| {
            if selected {
                require_available(catalog, model)?;
                if !state.selected_models.iter().any(|m| m == model) {
                    state.selected_models.push(model.into());
                }
            } else {
                state.selected_models.retain(|m| m != model);
                if state.selected_models.is_empty() {
                    return Err(ProxyError::Rejected("At least one model has to stay selected.".into()));
                }
            }
            state.replacements = prune(&state.replacements, &state.selected_models);
            Ok(())
        })
        .await
        .map(drop)
    }

    /// Lets one model answer for another, which is either selected or was replaced before.
    pub async fn replace(&self, provider: &str, from: &str, to: &str) -> Result<(), ProxyError> {
        let provider = self
            .change(provider, |state, catalog| {
                require_available(catalog, to)?;
                let known = state.selected_models.iter().any(|m| m == from) || state.replacements.contains_key(from);
                if from == to || !known {
                    return Err(ProxyError::Rejected(format!("'{from}' cannot be replaced with '{to}'.")));
                }
                replace(state, from, to);
                Ok(())
            })
            .await?;
        self.apply_to_configuration(&provider, from, to);
        log::info!("Model {from} of {} is now answered by {to}.", provider.name());
        Ok(())
    }

    /// Marks a replacement as accepted. The old id keeps working.
    pub async fn accept(&self, provider: &str, from: &str) -> Result<(), ProxyError> {
        self.change(provider, |state, _| {
            if !state.replacements.contains_key(from) {
                return Err(ProxyError::Rejected(format!("'{from}' was not replaced.")));
            }
            state.accepted_replacements.insert(from.into());
            Ok(())
        })
        .await
        .map(drop)
    }

    /// Stops accepting an id that was replaced.
    pub async fn forget(&self, provider: &str, from: &str) -> Result<(), ProxyError> {
        self.change(provider, |state, _| {
            state.replacements.remove(from);
            state.accepted_replacements.remove(from);
            Ok(())
        })
        .await
        .map(drop)
    }

    async fn change(
        &self,
        name: &str,
        change: impl Fn(&mut AuthState, Option<&ModelCatalog>) -> Result<(), ProxyError> + Send + Sync,
    ) -> Result<ProviderRef, ProxyError> {
        let provider = self.providers.iter().find(|p| p.name().eq_ignore_ascii_case(name)).cloned();
        let provider = provider.ok_or_else(|| ProxyError::Rejected(format!("Unknown provider '{name}'.")))?;

        let _guard = self.gate.lock().await;
        let catalog = self.list(&provider, Duration::MAX).await.catalog;
        provider.update_models(&mut |mut state| {
            change(&mut state, catalog.as_deref())?;
            if let Some(catalog) = &catalog {
                refresh_infos(&mut state, catalog);
            }
            Ok(state)
        })?;
        self.notify();
        Ok(provider)
    }

    async fn refresh(&self, provider: &ProviderRef) -> Result<(), ProxyError> {
        if !provider.is_connected() {
            return Ok(());
        }
        let list = self.list(provider, Duration::ZERO).await;
        let (Some(catalog), None) = (list.catalog, list.error) else { return Ok(()) };

        let mut replacements = Vec::new();
        if self.options.read().model_replacement.enabled {
            let known = provider.model_infos();
            for model in provider.selected_models().into_iter().filter(|m| is_retired(m, &known, &catalog)) {
                if let Some(successor) = find_successor(provider, &model, &catalog) {
                    replacements.push((model, successor));
                }
            }
        }
        self.save(provider, &catalog, &replacements)
    }

    fn cached(&self, provider: &ProviderRef) -> Option<ModelList> {
        self.lists.lock().unwrap_or_else(PoisonError::into_inner).get(provider.name()).cloned()
    }

    async fn known_list(&self, provider: &ProviderRef) -> ModelList {
        if let Some(list) = self.cached(provider) {
            return list;
        }
        let _guard = self.gate.lock().await;
        self.list(provider, Duration::MAX).await
    }

    /// The provider's model list, read again when it is older than `max_age`.
    async fn list(&self, provider: &ProviderRef, max_age: Duration) -> ModelList {
        let previous = self.cached(provider);
        if let Some(list) = previous.as_ref().filter(|list| list.read_at.elapsed() < max_age) {
            return list.clone();
        }
        let (catalog, error) = match provider.fetch_catalog().await {
            // An empty list is a hiccup, not every model being retired at once.
            Ok(Some(catalog)) if !catalog.models.is_empty() => (Some(Arc::new(catalog)), None),
            Ok(_) => (None, Some("The provider returned no models.".to_string())),
            Err(error) => {
                log::warn!("Could not read the model list of {}: {error}", provider.name());
                (None, Some(error.to_string()))
            }
        };
        let catalog = catalog.or_else(|| previous.and_then(|list| list.catalog));
        let list = ModelList { catalog, error, read_at: Instant::now() };
        self.lists.lock().unwrap_or_else(PoisonError::into_inner).insert(provider.name().into(), list.clone());
        list
    }

    fn save(
        &self,
        provider: &ProviderRef,
        catalog: &ModelCatalog,
        replacements: &[(String, String)],
    ) -> Result<(), ProxyError> {
        provider.update_models(&mut |mut state| {
            for (from, to) in replacements {
                replace(&mut state, from, to);
            }
            // State without model details comes from the configuration alone. Storing it just to
            // cache details would hide later edits to the configured models.
            if !replacements.is_empty() || !state.model_infos.is_empty() {
                refresh_infos(&mut state, catalog);
            }
            Ok(state)
        })?;
        for (from, to) in replacements {
            self.apply_to_configuration(provider, from, to);
            log::warn!(
                "Model {from} is no longer offered by {}; replaced it with {to}. Requests for the old name keep working.",
                provider.name()
            );
        }
        if !replacements.is_empty() {
            self.notify();
        }
        Ok(())
    }

    fn notify(&self) {
        if let Some(handler) = self.on_change.get() {
            handler(&list_all(&self.providers));
        }
    }

    fn apply_to_configuration(&self, provider: &ProviderRef, from: &str, to: &str) {
        // Another provider may still serve the same id, which keeps the reference valid.
        if !self.providers.iter().any(|p| p.selected_models().iter().any(|m| m == from)) {
            redirect_configuration(&mut self.options.write(), provider.name(), from, to);
        }
    }
}

fn find_successor(provider: &ProviderRef, model: &str, catalog: &ModelCatalog) -> Option<String> {
    let successor = successor::find(model, catalog.models.keys().map(String::as_str));
    if successor.is_none() {
        log::warn!(
            "Model {model} is no longer offered by {name} and has no newer version; choose another one or remove it \
             in the desktop app or with 'AiProxy models {name}'.",
            name = provider.name()
        );
    }
    successor.map(str::to_string)
}

fn require_available(catalog: Option<&ModelCatalog>, model: &str) -> Result<(), ProxyError> {
    if catalog.is_some_and(|c| c.models.contains_key(model)) {
        return Ok(());
    }
    Err(ProxyError::Rejected(format!("The provider does not offer '{model}'.")))
}

/// Only a model the provider used to list can have been retired. Some providers serve ids they
/// never list (custom deployments), and those must be left alone.
fn is_retired(model: &str, known: &ModelInfos, catalog: &ModelCatalog) -> bool {
    known.contains_key(model) && !catalog.listed.contains(model)
}

/// The model answering for a retired id, if that model is still selected.
pub fn find(provider: &dyn AuthProvider, model: &str) -> Option<String> {
    let target = provider.replacements().remove(model)?;
    provider.selected_models().contains(&target).then_some(target)
}

/// Puts `to` in the place of `from` and records the swap. Earlier replacements that led to `from`
/// are redirected as well, so every old id stays one step away from a live model.
pub fn replace(state: &mut AuthState, from: &str, to: &str) {
    let mut selected: Vec<String> = Vec::new();
    for model in state.selected_models.iter().map(|m| if m == from { to } else { m }).chain([to]) {
        if !selected.iter().any(|m| m == model) {
            selected.push(model.into());
        }
    }
    state.selected_models = selected;
    for target in state.replacements.values_mut().filter(|target| *target == from) {
        *target = to.into();
    }
    state.replacements.insert(from.into(), to.into());
    state.replacements.remove(to);
    // Accepting covered the earlier swap, not this one.
    state.accepted_replacements.remove(from);
}

/// The replacements that make sense for a selection: the stand-in is selected, the old id is not.
pub fn prune(replacements: &BTreeMap<String, String>, selected: &[String]) -> BTreeMap<String, String> {
    let valid = replacements.iter().filter(|(from, to)| selected.contains(to) && !selected.contains(from));
    valid.map(|(from, to)| (from.clone(), to.clone())).collect()
}

/// Updates the stored details. Selected models that are not listed keep what was known about them.
pub fn refresh_infos(state: &mut AuthState, catalog: &ModelCatalog) {
    let mut infos = catalog.models.clone();
    for model in &state.selected_models {
        if let Some(info) = state.model_infos.get(model) {
            infos.entry(model.clone()).or_insert_with(|| info.clone());
        }
    }
    state.model_infos = infos;
}

fn redirect_configuration(options: &mut AiProxyOptions, provider: &str, from: &str, to: &str) {
    let redirect = |models: &mut Vec<String>| {
        let mut result: Vec<String> = Vec::new();
        for model in models.drain(..).map(|m| if m.eq_ignore_ascii_case(from) { to.to_string() } else { m }) {
            if !result.iter().any(|m| m.eq_ignore_ascii_case(&model)) {
                result.push(model);
            }
        }
        *models = result;
    };
    redirect(&mut options.fallback.exclude);
    options.fallback.chains.iter_mut().for_each(|chain| redirect(&mut chain.models));

    for gear in options.gearbox.gears.iter_mut().filter(|g| g.model.eq_ignore_ascii_case(from)) {
        if gear.label == priority::derive_label(from) {
            gear.label = priority::derive_label(to);
        }
        gear.model = to.into();
    }

    let caveman = &mut options.caveman;
    if caveman.model.eq_ignore_ascii_case(from) && caveman.provider.eq_ignore_ascii_case(provider) {
        caveman.model = to.into();
    }
}
