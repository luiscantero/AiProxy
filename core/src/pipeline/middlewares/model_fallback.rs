use async_trait::async_trait;

use crate::auth::{ModelInfo, ProviderRef};
use crate::error::ProxyError;
use crate::models::resolver::{ProviderModels, resolve_for_model};
use crate::models::{priority, reasoning_effort, retired};
use crate::options::{FallbackMode, FallbackOptions, SharedOptions};
use crate::pipeline::{ChatContext, ChatMiddleware, JsonObject, Next};

/// Sends a request to another model when its own is unavailable. The client does not notice,
/// because the upstream's status is known before anything is passed on.
pub struct ModelFallback {
    options: SharedOptions,
    providers: Vec<ProviderRef>,
}

impl ModelFallback {
    pub fn new(options: SharedOptions, providers: Vec<ProviderRef>) -> Self {
        Self { options, providers }
    }

    /// The connected models that can serve this request, best substitute first.
    ///
    /// The priority order decides if there is one: other versions of the same model, then one
    /// step down at a time, so an outage does not move every request to the most expensive
    /// model. Stronger models are the last resort. Models without a rank come in between, by
    /// family, then the smallest sufficient context window, then selection order.
    fn alternatives(&self, options: &FallbackOptions, context: &ChatContext) -> Vec<String> {
        let ranking = self.options.read().model_priority_high_to_low.clone();
        let primary = &context.model;
        // A primary without a rank counts as weaker than the whole list.
        let primary_rank = priority::rank(&ranking, primary).unwrap_or(ranking.len());
        let (needs_vision, needs_tools) = (has_images(&context.request), has_tools(&context.request));

        let mut catalog: Vec<(String, Option<ModelInfo>)> = Vec::new();
        for provider in &self.providers {
            let mut infos = provider.model_infos();
            for model in provider.selected_models() {
                if !catalog.iter().any(|(known, _)| known.eq_ignore_ascii_case(&model)) {
                    let info = infos.remove(&model);
                    catalog.push((model, info));
                }
            }
        }
        let primary_info =
            catalog.iter().find(|(m, _)| m.eq_ignore_ascii_case(primary)).and_then(|(_, info)| info.clone());
        let window = primary_info.as_ref().and_then(|i| i.max_context_window_tokens);
        let family = primary_info.and_then(|i| i.family).filter(|f| !f.is_empty());

        let mut ranked = Vec::new();
        for (position, (model, info)) in catalog.into_iter().enumerate() {
            let info = info.unwrap_or_default();
            let available = info.max_context_window_tokens;
            // What a provider does not report counts as supported.
            let unsuitable = (needs_vision && info.supports_vision == Some(false))
                || (needs_tools && info.supports_tool_calls == Some(false))
                || window.zip(available).is_some_and(|(needed, available)| available < needed);
            let excluded = options.exclude.iter().any(|m| m.eq_ignore_ascii_case(&model));
            if unsuitable || excluded || model.eq_ignore_ascii_case(primary) {
                continue;
            }

            let (tier, step) = match priority::rank(&ranking, &model) {
                Some(rank) if rank >= primary_rank => (0, rank),
                None => (1, 0),
                Some(rank) => (2, primary_rank - rank),
            };
            let same_family = family.is_some() && lower(&info.family) == lower(&family);
            let excess = window.zip(available).map_or(u64::MAX, |(needed, available)| available - needed);
            ranked.push(((tier, step, !same_family, excess, position), model));
        }
        ranked.sort();
        let models: Vec<_> = ranked.into_iter().map(|(_, model)| model).take(options.max_candidates).collect();
        log::debug!("Auto fallback candidates for {primary}: {}.", models.join(", "));
        models
    }
}

fn lower(text: &Option<String>) -> Option<String> {
    text.as_ref().map(|t| t.to_ascii_lowercase())
}

fn has_images(request: &JsonObject) -> bool {
    let messages = request.get("messages").and_then(|m| m.as_array()).into_iter().flatten();
    let mut parts = messages.filter_map(|m| m["content"].as_array()).flatten();
    parts.any(|part| part["type"] == "image_url" || part["type"] == "input_image")
}

fn has_tools(request: &JsonObject) -> bool {
    request.get("tools").and_then(|t| t.as_array()).is_some_and(|t| !t.is_empty())
}

#[async_trait]
impl ChatMiddleware for ModelFallback {
    fn name(&self) -> &'static str {
        "ModelFallback"
    }

    fn description(&self) -> String {
        let options = &self.options.read().fallback;
        let source = match options.mode {
            FallbackMode::Auto => format!(
                "Alternatives are picked automatically from the connected models (up to {} per request), preferring a \
                 large enough context window and the capabilities the request actually uses, and stepping down \
                 ModelPriorityHighToLow (or the same family, when nothing is configured).",
                options.max_candidates
            ),
            FallbackMode::Chains => "Alternatives come only from the configured Fallback.Chains.".into(),
        };
        format!(
            "Retries a request against another model when the upstream returns a retryable status (429, 5xx); the swap \
             is invisible to the client. {source} {} explicit chain(s) configured under Fallback.Chains in \
             appsettings.json.",
            options.chains.len()
        )
    }

    fn is_enabled(&self) -> bool {
        self.options.read().fallback.enabled
    }

    fn validate_models(&self, connected: &[ProviderModels]) -> Vec<String> {
        let options = &mut self.options.write().fallback;
        if !options.enabled {
            return vec![];
        }
        let is_known = |model: &String| connected.iter().flat_map(|p| &p.models).any(|m| m.eq_ignore_ascii_case(model));
        let mut problems = vec![];
        for (i, chain) in options.chains.iter_mut().enumerate() {
            let (kept, unknown): (Vec<_>, Vec<_>) = std::mem::take(&mut chain.models).into_iter().partition(is_known);
            chain.models = kept;
            if !unknown.is_empty() {
                problems.push(format!("Fallback chain {}: {} (pruned from the chain)", i + 1, unknown.join(", ")));
            }
        }
        let usable = options.chains.iter().any(|chain| chain.models.len() > 1);
        options.enabled = usable || options.mode == FallbackMode::Auto;
        problems
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError> {
        let (options, rescue_retired) = {
            let options = self.options.read();
            // A retired model whose line has ended arrives here as an error. Rescuing that request
            // is part of replacing models, so it works even while fallback is switched off.
            (options.fallback.clone(), options.model_replacement.enabled)
        };
        let chain = options.chains.iter().map(|chain| &chain.models);
        let chain =
            chain.filter(|m| m.len() > 1 && m[0].eq_ignore_ascii_case(&context.model)).find(|_| options.enabled);
        if options.enabled && chain.is_none() && options.mode == FallbackMode::Chains {
            return next.run(context).await;
        }

        // Why the current model has to be given up, or `None` if the error is final.
        let give_up_reason = |error: &ProxyError| match error {
            ProxyError::Upstream { status, .. } if options.enabled && options.retry_status_codes.contains(status) => {
                Some(format!("upstream returned retryable status {status}"))
            }
            ProxyError::Upstream { status, body } if rescue_retired && retired::is_retired(*status, body) => {
                Some("the upstream no longer accepts it".into())
            }
            ProxyError::Transport(message) if options.enabled => {
                Some(format!("the request failed at the transport level ({message})"))
            }
            _ => None,
        };

        let Err(mut error) = next.run(context).await else { return Ok(()) };
        let Some(mut reason) = give_up_reason(&error) else { return Err(error) };
        let primary = context.model.clone();
        // Only worked out after a failure, so a normal request pays nothing for it.
        let alternatives = chain.map_or_else(|| self.alternatives(&options, context), |chain| chain[1..].to_vec());

        for (i, model) in alternatives.iter().enumerate() {
            let Some(provider) = resolve_for_model(&self.providers, model) else {
                log::warn!("Fallback model {model} is not exposed by any connected provider; skipping it.");
                continue;
            };
            log::warn!(
                "Model {} was abandoned because {reason}; now using {model} (fallback {} of {}).",
                context.model,
                i + 1,
                alternatives.len()
            );
            let (from, to) = (context.provider.model_infos(), provider.model_infos());
            reasoning_effort::drop_unsupported(&mut context.request, from.get(&context.model), to.get(model));
            context.redirect(provider, model);

            match next.run(context).await {
                Ok(()) => {
                    log::info!("Fallback model {model} served the request.");
                    return Ok(());
                }
                Err(next_error) => {
                    error = next_error;
                    reason = give_up_reason(&error).ok_or_else(|| error.clone())?;
                }
            }
        }
        log::warn!("Fallback for {primary} is exhausted; {} also failed because {reason}.", context.model);
        Err(error)
    }
}
