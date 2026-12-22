use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use async_trait::async_trait;

use crate::auth::ProviderRef;
use crate::error::ProxyError;
use crate::models::priority;
use crate::models::resolver::{ProviderModels, resolve_for_model};
use crate::options::{AiProxyOptions, GearOptions, GearboxOptions, SharedOptions};
use crate::pipeline::{ChatContext, ChatMiddleware, Next};

pub const NEUTRAL: &str = "N";

/// The engaged gear, shared between the middleware and the control routes.
pub struct GearboxState(RwLock<String>);

impl GearboxState {
    pub fn new(selected: &str) -> Self {
        let state = Self(RwLock::default());
        state.select(selected);
        state
    }

    pub fn selected(&self) -> String {
        self.0.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub fn select(&self, position: &str) {
        let position = position.trim();
        let neutral = position.is_empty() || position.eq_ignore_ascii_case(NEUTRAL);
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = if neutral { NEUTRAL } else { position }.into();
    }

    pub fn is_neutral(&self) -> bool {
        self.selected() == NEUTRAL
    }
}

/// Sends every request to the model of the engaged gear, whatever the client asked for. Neutral,
/// and gears without a model, leave requests alone.
pub struct Gearbox {
    options: SharedOptions,
    state: Arc<GearboxState>,
    providers: Vec<ProviderRef>,
    /// The gears were built from the selected models, not configured.
    automatic: AtomicBool,
}

impl Gearbox {
    pub fn new(options: SharedOptions, state: Arc<GearboxState>, providers: Vec<ProviderRef>) -> Self {
        Self { options, state, providers, automatic: AtomicBool::new(false) }
    }

    /// Lays automatic gears out again after the selected models changed. The engaged model stays
    /// engaged even if its gear moved; if it is gone, the gearbox returns to Neutral.
    pub fn rebuild_auto_gears(&self, connected: &[ProviderModels]) {
        let options = &mut *self.options.write();
        if !options.gearbox.enabled || !self.automatic.load(Ordering::Relaxed) {
            return;
        }
        let engaged = find_gear(&options.gearbox, &self.state.selected()).map(|gear| gear.model.clone());
        let gears = build_gears(options, connected);
        let position = gears.iter().find(|g| Some(&g.model) == engaged.as_ref()).map(|g| g.position.clone());
        // Neutral in between, so no request sees the old position on the new layout.
        self.state.select(NEUTRAL);
        options.gearbox.gears = gears;
        self.state.select(position.as_deref().unwrap_or(NEUTRAL));
    }

    /// The engaged gear and its effect, for the log.
    pub fn describe_selection(&self) -> String {
        const PASS_THROUGH: &str = "requests keep the model the client asked for";
        let selected = self.state.selected();
        if self.state.is_neutral() {
            return format!("Neutral (N) - {PASS_THROUGH}");
        }
        match find_gear(&self.options.read().gearbox, &selected) {
            None => format!("[{selected}] (unknown gear) - {PASS_THROUGH}"),
            Some(gear) if gear.model.trim().is_empty() => {
                format!("[{}] {} - pass-through, {PASS_THROUGH}", gear.position, name(gear))
            }
            Some(gear) => format!("[{}] {} -> {}", gear.position, name(gear), gear.model),
        }
    }
}

pub(crate) fn find_gear<'a>(gearbox: &'a GearboxOptions, position: &str) -> Option<&'a GearOptions> {
    gearbox.gears.iter().find(|gear| gear.position.eq_ignore_ascii_case(position))
}

fn name(gear: &GearOptions) -> &str {
    if gear.label.trim().is_empty() { &gear.position } else { &gear.label }
}

/// One gear per model. With a priority order the strongest models are kept, and gear 1 is the
/// cheapest of them. Without one, the models keep their order.
fn build_gears(options: &AiProxyOptions, connected: &[ProviderModels]) -> Vec<GearOptions> {
    let mut models: Vec<String> = Vec::new();
    for model in connected.iter().flat_map(|p| &p.models) {
        if !models.iter().any(|m| m.eq_ignore_ascii_case(model)) {
            models.push(model.clone());
        }
    }
    let ranking = &options.model_priority_high_to_low;
    let mut models = priority::order(ranking, models);
    models.truncate(options.gearbox.max_auto_gears);
    if !ranking.is_empty() {
        models.reverse();
    }
    let gear = |(i, model): (usize, String)| GearOptions {
        position: (i + 1).to_string(),
        label: priority::derive_label(&model),
        model,
    };
    models.into_iter().enumerate().map(gear).collect()
}

#[async_trait]
impl ChatMiddleware for Gearbox {
    fn name(&self) -> &'static str {
        "Gearbox"
    }

    fn description(&self) -> String {
        let options = self.options.read();
        let gears = if self.automatic.load(Ordering::Relaxed) {
            format!("The {} gear(s) follow the selected models.", options.gearbox.gears.len())
        } else {
            format!("{} gear(s) configured.", options.gearbox.gears.len())
        };
        format!(
            "Forces every request onto the model of the gear currently engaged, whatever model the client asked for. \
             Shift gears in the desktop app or at {}/gearbox; Neutral (N) passes requests through untouched. {gears}",
            options.listen_url.trim_end_matches('/')
        )
    }

    fn is_enabled(&self) -> bool {
        self.options.read().gearbox.enabled
    }

    fn validate_models(&self, connected: &[ProviderModels]) -> Vec<String> {
        let mut problems = vec![];
        {
            let options = &mut *self.options.write();
            if !options.gearbox.enabled {
                return problems;
            }
            if options.gearbox.gears.is_empty() {
                // With no model connected yet there are no gears either; they appear as soon as
                // models are selected.
                self.automatic.store(true, Ordering::Relaxed);
                options.gearbox.gears = build_gears(options, connected);
            }

            let is_known = |gear: &GearOptions| {
                let mut models = connected.iter().flat_map(|p| &p.models);
                gear.model.trim().is_empty() || models.any(|m| m.eq_ignore_ascii_case(&gear.model))
            };
            let gears = std::mem::take(&mut options.gearbox.gears);
            let (kept, removed): (Vec<_>, Vec<_>) = gears.into_iter().partition(is_known);
            options.gearbox.gears = kept;
            if !removed.is_empty() {
                let list = removed.iter().map(|g| format!("'{}' ({}) -> {}", g.position, name(g), g.model));
                problems
                    .push(format!("Gearbox gears: {} (removed from the shifter)", list.collect::<Vec<_>>().join(", ")));
                if removed.iter().any(|g| g.position.eq_ignore_ascii_case(&self.state.selected())) {
                    self.state.select(NEUTRAL);
                }
                options.gearbox.enabled = options.gearbox.gears.iter().any(|g| !g.model.trim().is_empty());
            }
        }
        problems
    }

    async fn invoke(&self, context: &mut ChatContext, next: Next<'_>) -> Result<(), ProxyError> {
        let selected = self.state.selected();
        let model = {
            let gearbox = &self.options.read().gearbox;
            let gear = find_gear(gearbox, &selected).filter(|_| gearbox.enabled);
            gear.map(|gear| gear.model.clone()).filter(|model| !model.trim().is_empty())
        };
        if let Some(model) = model.filter(|model| !model.eq_ignore_ascii_case(&context.model)) {
            match resolve_for_model(&self.providers, &model) {
                Some(provider) => {
                    log::info!("Gearbox [{selected}] shifting request from {} to {model}.", context.model);
                    context.redirect(provider, &model);
                }
                None => log::warn!(
                    "Gearbox gear [{selected}] maps to model {model}, which no connected provider exposes; leaving the \
                     request on {}.",
                    context.model
                ),
            }
        }
        next.run(context).await
    }
}
