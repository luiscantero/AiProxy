//! Finds the provider that serves a model.

use super::{reasoning_effort, replacement};
use crate::auth::{AuthProvider, ProviderRef};
use crate::options::ReasoningEffortOptions;

/// A provider and the models selected from it.
#[derive(Clone)]
pub struct ProviderModels {
    pub provider: ProviderRef,
    pub models: Vec<String>,
}

/// An id offered to clients and the model behind it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Published {
    pub id: String,
    pub model: String,
}

pub struct ResolvedModel {
    pub provider: ProviderRef,
    pub model: String,
    pub reasoning_effort: Option<String>,
}

/// The first provider that offers a model.
pub fn resolve_for_model(providers: &[ProviderRef], model: &str) -> Option<ProviderRef> {
    providers.iter().find(|p| p.selected_models().iter().any(|m| m == model)).cloned()
}

/// Every provider with at least one selected model.
pub fn list_all(providers: &[ProviderRef]) -> Vec<ProviderModels> {
    let all = providers.iter().map(|p| ProviderModels { provider: p.clone(), models: p.selected_models() });
    all.filter(|p| !p.models.is_empty()).collect()
}

/// The selected models plus the retired ids they answer for. Old ids stay listed because a client
/// may drop a model its user had picked as soon as it disappears from the list.
pub fn list_published(provider: &dyn AuthProvider) -> Vec<Published> {
    let selected = provider.selected_models();
    let replaced = replacement::prune(&provider.replacements(), &selected);
    let current = selected.into_iter().map(|model| Published { id: model.clone(), model });
    current.chain(replaced.into_iter().map(|(id, model)| Published { id, model })).collect()
}

/// Resolves the id a client asked for. It may be a retired one or carry an effort suffix. A real
/// id always wins, so one that contains a colon is never cut.
pub fn resolve_requested(
    providers: &[ProviderRef],
    id: &str,
    efforts: &ReasoningEffortOptions,
) -> Option<ResolvedModel> {
    if let Some((provider, model)) = resolve_current(providers, id) {
        return Some(ResolvedModel { provider, model, reasoning_effort: None });
    }
    if !efforts.enabled {
        return None;
    }
    let (name, suffix) = reasoning_effort::split(id)?;
    let (provider, model) = resolve_current(providers, name)?;
    let level = reasoning_effort::match_level(provider.model_infos().get(&model), suffix, efforts);
    // A replacement may lack the level the old model had; its default beats an error.
    if level.is_none() && model == name {
        return None;
    }
    Some(ResolvedModel { provider, model, reasoning_effort: level })
}

/// Follows a replacement when the id has been retired. A model that is selected anywhere wins
/// over a replaced one.
fn resolve_current(providers: &[ProviderRef], id: &str) -> Option<(ProviderRef, String)> {
    if let Some(provider) = resolve_for_model(providers, id) {
        return Some((provider, id.into()));
    }
    providers.iter().find_map(|p| Some((p.clone(), replacement::find(&**p, id)?)))
}
